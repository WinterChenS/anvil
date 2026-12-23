/**
 * The IM channels API.
 *
 * A channel is an inbound entry point from a chat service (DingTalk) into a
 * real local Anvil session. It is deliberately separate from connectors: a
 * connector is a tool an agent calls out to, a channel is a long-lived inbound
 * listener with its own allowlist, session mapping and lifecycle.
 */
import { invokeHost, isTauriHost } from '../../host/tauri'

export type ChannelFieldKind = 'text' | 'password' | 'select'

export interface ChannelFieldOption {
  value: string
  label: string
}

export interface ChannelField {
  key: string
  label: string
  hint: string
  placeholder: string
  kind: ChannelFieldKind
  /** The value never reaches the UI; `secretsSet` says one is stored. */
  secret: boolean
  required: boolean
  options: ChannelFieldOption[]
}

export interface ChannelType {
  id: string
  name: string
  description: string
  capabilities: string[]
  fields: ChannelField[]
}

export type ChannelStatus = 'stopped' | 'starting' | 'running' | 'reconnecting' | 'error'

export interface ChannelRecord {
  id: string
  kind: string
  kindName: string
  name: string
  agentId: string
  agentName: string
  enabled: boolean
  status: ChannelStatus | string
  lastError: string | null
  lastConnectedAt: string | null
  config: Record<string, string>
  secretsSet: string[]
  peerCount: number
  createdAt: string
  updatedAt: string
}

export interface ChannelAgent {
  id: string
  name: string
  runtimeId: string
  modelId: string
  permission: string
  enabled: boolean
}

export interface ChannelOverview {
  types: ChannelType[]
  channels: ChannelRecord[]
  agents: ChannelAgent[]
}

export interface ChannelPeer {
  peerKey: string
  peerKind: string
  peerName: string
  sessionId: string
  lastActiveAt: string
}

export interface ChannelDraft {
  id?: string
  kind: string
  name: string
  agentId: string
  enabled: boolean
  config: Record<string, string>
}

/** Event emitted whenever a channel's runtime state or peer mapping changes. */
export const CHANNELS_EVENT = 'anvil://channels'

/** Whether the page runs inside the Tauri desktop host. */
export function hasChannelHost(): boolean {
  return isTauriHost()
}

export function loadChannels(): Promise<ChannelOverview> {
  return invokeHost<ChannelOverview>('channels_overview')
}

export function saveChannel(draft: ChannelDraft): Promise<ChannelOverview> {
  return invokeHost<ChannelOverview>('channel_save', { draft })
}

export function deleteChannel(id: string): Promise<ChannelOverview> {
  return invokeHost<ChannelOverview>('channel_delete', { id })
}

export function toggleChannel(id: string, enabled: boolean): Promise<ChannelOverview> {
  return invokeHost<ChannelOverview>('channel_toggle', { id, enabled })
}

export function restartChannel(id: string): Promise<ChannelOverview> {
  return invokeHost<ChannelOverview>('channel_restart', { id })
}

export function loadChannelPeers(id: string): Promise<ChannelPeer[]> {
  return invokeHost<ChannelPeer[]>('channel_peers', { id })
}

export function renameChannelPeer(id: string, peerKey: string, name: string): Promise<ChannelPeer[]> {
  return invokeHost<ChannelPeer[]>('channel_rename_peer', { id, peerKey, name })
}

/** Push a test message to one existing peer of an enabled channel. */
export function pushChannel(id: string, peerKey: string, text: string): Promise<number> {
  return invokeHost<number>('channel_push', { id, peerKey, text })
}
