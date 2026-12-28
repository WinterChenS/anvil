//! Operator collaboration sink implementation for the Anvi browser runtime
//! (ARCH-03).
//!
//! [`RuntimeCollaboration`] implements the operator's
//! `superbot::browser::collab::OperatorCollaboration` trait over
//! [`AnviBrowserControl`], so an operator core mounted on the persistent Anvi
//! session tab can forward its events to the session state machine and poll
//! the supervisor/host deliveries addressed to it.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anvil_browser_session::{
    BrowserSessionId, DeliveryBatch, MachineOutcome, OperatorDelivery, OperatorEvent, SessionError,
};

use crate::superbot::browser::collab::{COLLAB_POLL_INTERVAL_MS, OperatorCollaboration};

/// State-machine control surface used by the operator collaboration sink.
/// Implemented by [`super::AnviBrowserRuntime`] for any broker; tests can use
/// the same runtime with a fake broker.
pub trait AnviBrowserControl: Send + Sync {
    /// Forwards one sanitized operator event to the session machine.
    fn apply_operator_event(
        &self,
        session: &BrowserSessionId,
        event: OperatorEvent,
    ) -> Result<MachineOutcome, SessionError>;
    /// Returns supervisor/host deliveries with `seq > cursor` (bounded page).
    fn deliveries_for(
        &self,
        session: &BrowserSessionId,
        cursor: u64,
        limit: usize,
    ) -> Result<DeliveryBatch, SessionError>;
}

impl<B: anvil_browser_session::BrowserBroker + Send + 'static> AnviBrowserControl
    for super::AnviBrowserRuntime<B>
{
    fn apply_operator_event(
        &self,
        session: &BrowserSessionId,
        event: OperatorEvent,
    ) -> Result<MachineOutcome, SessionError> {
        super::AnviBrowserRuntime::apply_operator_event(self, session, event)
    }

    fn deliveries_for(
        &self,
        session: &BrowserSessionId,
        cursor: u64,
        limit: usize,
    ) -> Result<DeliveryBatch, SessionError> {
        super::AnviBrowserRuntime::deliveries_for(self, session, cursor, limit)
    }
}

/// Collaboration sink backed by an Anvi runtime control handle and one session
/// delivery cursor.
pub(crate) struct RuntimeCollaboration {
    control: Arc<dyn AnviBrowserControl>,
    session: BrowserSessionId,
    cursor: Mutex<u64>,
}

#[allow(dead_code)]
impl RuntimeCollaboration {
    /// Creates a sink whose cursor starts after the deliveries already queued
    /// for the session (the new operator run must not replay stale decisions).
    pub(crate) fn new(control: Arc<dyn AnviBrowserControl>, session: BrowserSessionId) -> Self {
        let cursor = control
            .deliveries_for(&session, 0, anvil_browser_session::MAX_DELIVERY_PAGE)
            .map(|batch| batch.next_cursor)
            .unwrap_or(0);
        Self {
            control,
            session,
            cursor: Mutex::new(cursor),
        }
    }

    /// Current delivery cursor (test/diagnostic helper).
    pub(crate) fn cursor(&self) -> u64 {
        *self.cursor.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn take_ready(&self, limit: usize) -> Vec<OperatorDelivery> {
        let limit = limit.clamp(1, anvil_browser_session::MAX_DELIVERY_PAGE);
        let mut guard = self.cursor.lock().unwrap_or_else(|p| p.into_inner());
        match self.control.deliveries_for(&self.session, *guard, limit) {
            Ok(batch) => {
                *guard = batch.next_cursor;
                batch.deliveries
            }
            Err(_) => Vec::new(),
        }
    }
}

impl OperatorCollaboration for RuntimeCollaboration {
    fn emit_operator_event(&self, event: OperatorEvent) {
        // Delivery/validation failures fail closed inside the machine; the
        // operator's own response is unaffected.
        let _ = self.control.apply_operator_event(&self.session, event);
    }

    fn wait_for_delivery(&self, timeout: Duration) -> Option<OperatorDelivery> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(delivery) = self.take_ready(1).into_iter().next() {
                return Some(delivery);
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(COLLAB_POLL_INTERVAL_MS));
        }
    }

    fn take_ready_deliveries(&self, limit: usize) -> Vec<OperatorDelivery> {
        self.take_ready(limit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    struct FakeControl {
        state: Mutex<VecDeque<OperatorDelivery>>,
        emitted: Mutex<Vec<OperatorEvent>>,
    }

    impl AnviBrowserControl for FakeControl {
        fn apply_operator_event(
            &self,
            _session: &BrowserSessionId,
            event: OperatorEvent,
        ) -> Result<MachineOutcome, SessionError> {
            self.emitted.lock().unwrap().push(event);
            Ok(MachineOutcome {
                event: None,
                deliveries: Vec::new(),
                actions: Vec::new(),
            })
        }

        fn deliveries_for(
            &self,
            _session: &BrowserSessionId,
            cursor: u64,
            limit: usize,
        ) -> Result<DeliveryBatch, SessionError> {
            let queue = self.state.lock().unwrap();
            let deliveries: Vec<OperatorDelivery> = queue
                .iter()
                .filter(|delivery| delivery.seq > cursor)
                .take(limit)
                .cloned()
                .collect();
            let next_cursor = deliveries
                .last()
                .map(|delivery| delivery.seq)
                .unwrap_or(cursor);
            Ok(DeliveryBatch {
                deliveries,
                next_cursor,
            })
        }
    }

    fn delivery(seq: u64, session: &BrowserSessionId) -> OperatorDelivery {
        OperatorDelivery {
            id: anvil_browser_session::MessageId::new(format!("delivery-{seq}")),
            seq,
            at: seq,
            session_id: session.clone(),
            activation_id: None,
            payload: anvil_browser_session::OperatorInbound::Command {
                command: anvil_browser_session::SupervisorCommand::Continue {
                    instruction: Some(format!("step {seq}")),
                },
            },
        }
    }

    #[test]
    fn collaboration_advances_cursor_skips_stale_deliveries_and_forwards_events() {
        let session = BrowserSessionId::from("default");
        let queue = VecDeque::from([delivery(1, &session), delivery(2, &session)]);
        let control = Arc::new(FakeControl {
            state: Mutex::new(queue),
            emitted: Mutex::new(Vec::new()),
        });
        // New sink starts after the already queued deliveries (no replay).
        let collaboration = RuntimeCollaboration::new(control.clone(), session.clone());
        assert_eq!(collaboration.cursor(), 2);
        assert!(collaboration.take_ready_deliveries(4).is_empty());
        // A new delivery is returned exactly once, then the wait times out.
        control
            .state
            .lock()
            .unwrap()
            .push_back(delivery(3, &session));
        let ready = collaboration.take_ready_deliveries(4);
        assert_eq!(ready.len(), 1);
        assert_eq!(ready[0].seq, 3);
        assert_eq!(collaboration.cursor(), 3);
        assert!(collaboration.take_ready_deliveries(4).is_empty());
        assert!(
            collaboration
                .wait_for_delivery(Duration::from_millis(1))
                .is_none()
        );
        // Events are forwarded to the machine control surface.
        collaboration.emit_operator_event(OperatorEvent::Progress {
            detail: "browser snapshot ok".into(),
            step: None,
            url: None,
            title: None,
            task_id: None,
        });
        assert_eq!(
            control.emitted.lock().unwrap().len(),
            1,
            "operator event was not forwarded"
        );
    }
}
