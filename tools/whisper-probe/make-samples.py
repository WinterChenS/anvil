"""生成探针用的自制语音样本（SAPI，本机语音，不联网）。

输出 16 kHz / 16 bit / 单声道 WAV，正好是 Whisper 的输入格式，避免重采样影响
对识别质量的判断。三段覆盖中文、英文和中英混说，台词包含议程、负责人、数字
和截止时间——这些是会议纪要真正要抓的信息。
"""

import pathlib
import subprocess
import sys

import win32com.client

SAFT16kHz16BitMono = 14

SAMPLES = {
    "zh-notice.wav": (
        "Microsoft Huihui Desktop",
        "第一项议题，确认本周的发布计划。负责人是李明，截止时间是十二月十二日下午三点。"
        "第二项，客户反馈的登录问题已经定位，明天上午修复。",
    ),
    "en-standup.wav": (
        "Microsoft Zira Desktop",
        "The first item is the release plan. Sarah owns the migration and will report back on Friday. "
        "The second item is the login issue reported by three customers.",
    ),
    "mixed-review.wav": (
        "Microsoft Huihui Desktop",
        "这周的 OKR 检查，marketing 的转化率目标是百分之十五，deadline 是下周三。"
        "Alice 负责对接，其他同学同步进展。",
    ),
}


def main() -> int:
    out_dir = pathlib.Path(sys.argv[1] if len(sys.argv) > 1 else ".")
    out_dir.mkdir(parents=True, exist_ok=True)
    raw_dir = out_dir / "raw"
    raw_dir.mkdir(parents=True, exist_ok=True)

    voice = win32com.client.Dispatch("SAPI.SpVoice")
    voices = {v.GetDescription(): v for v in voice.GetVoices()}

    def resolve(prefix: str):
        for description, token in voices.items():
            if description.startswith(prefix):
                return token
        return None

    for name, (voice_name, text) in SAMPLES.items():
        token = resolve(voice_name)
        if token is None:
            print(f"missing voice: {voice_name} (have: {sorted(voices)})", file=sys.stderr)
            return 1

        stream = win32com.client.Dispatch("SAPI.SpFileStream")
        # SpFileStream.Format 在 win32com 下改不回原对象，SAPI 实际按 12 kHz 落盘；
        # 这里先收原始文件，再用 ffmpeg 上采样到 Whisper 的 16 kHz 单声道。
        audio_format = stream.Format
        audio_format.Type = SAFT16kHz16BitMono
        stream.Format = audio_format
        raw_path = raw_dir / name
        stream.Open(str(raw_path), 3)  # SSFMCreateForWrite
        voice.Voice = token
        voice.Rate = -1  # 稍慢，接近会议语速且吐字更清楚
        voice.AudioOutputStream = stream
        voice.Speak(text)
        stream.Close()

        path = out_dir / name
        subprocess.run(
            [
                "ffmpeg",
                "-v", "error",
                "-y",
                "-i", str(raw_path),
                "-ar", "16000",
                "-ac", "1",
                "-c:a", "pcm_s16le",
                str(path),
            ],
            check=True,
        )
        print(f"{path} {path.stat().st_size} bytes")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
