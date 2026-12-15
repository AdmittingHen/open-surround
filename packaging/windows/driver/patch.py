#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
"""Turn a checkout of Virtual Audio Driver (MIT, VirtualDrivers/Virtual-Audio-Driver)
into the 12-channel "Open Surround (Advanced)" playback device.

Changes: speaker formats become 7.1.4 (12 ch) at 44.1-96 kHz / 16-32 bit
(stereo kept for compatibility); the device, service and file names and the
hardware ID become Open Surround's so it never clashes with the upstream
driver. Nothing else is touched.

usage: patch.py <checkout>
"""
import re
import sys
from pathlib import Path

MASK_714 = "0x2D63F"  # FL FR FC LFE BL BR SL SR TFL TFR TBL TBR
NAME = "Open Surround (Advanced)"


def fmt(ch, rate, bits, mask, float_=False):
    sub = "KSDATAFORMAT_SUBTYPE_IEEE_FLOAT" if float_ else "KSDATAFORMAT_SUBTYPE_PCM"
    container = 32 if bits == 24 and float_ else bits
    return f"""    {{
        {{
            sizeof(KSDATAFORMAT_WAVEFORMATEXTENSIBLE), 0, 0, 0,
            STATICGUIDOF(KSDATAFORMAT_TYPE_AUDIO),
            STATICGUIDOF({sub}),
            STATICGUIDOF(KSDATAFORMAT_SPECIFIER_WAVEFORMATEX)
        }},
        {{
            {{
                WAVE_FORMAT_EXTENSIBLE, {ch}, {rate},
                {rate} * {ch} * {container} / 8, {ch} * {container} / 8, {container},
                sizeof(WAVEFORMATEXTENSIBLE) - sizeof(WAVEFORMATEX)
            }},
            {bits}, {mask},
            STATICGUIDOF({sub})
        }}
    }},
"""


def read(p):
    """Text of a file and its encoding (INF files are often UTF-16)."""
    b = p.read_bytes()
    if b.startswith(b"\xff\xfe") or b.startswith(b"\xfe\xff"):
        return b.decode("utf-16"), "utf-16"
    return b.decode("utf-8", errors="surrogateescape"), "utf-8"


def write(p, text, enc):
    if enc == "utf-16":
        p.write_bytes(text.encode("utf-16"))  # keeps a BOM
    else:
        p.write_bytes(text.encode("utf-8", errors="surrogateescape"))


def main():
    root = Path(sys.argv[1])
    table = root / "Source/Filters/speakerwavtable.h"
    t = table.read_text()

    formats = []
    # Default first: 7.1.4, 24-bit, 48 kHz.
    combos = [(48000, 24, False)]
    for rate in (44100, 48000, 88200, 96000):
        for bits, fl in ((16, False), (24, False), (32, True)):
            if (rate, bits, fl) not in combos:
                combos.append((rate, bits, fl))
    for rate, bits, fl in combos:
        formats.append(fmt(12, rate, bits, MASK_714, fl))
    for rate in (44100, 48000):
        formats.append(fmt(2, rate, 16, "KSAUDIO_SPEAKER_STEREO"))
    n = len(formats)

    start = t.index("KSDATAFORMAT_WAVEFORMATEXTENSIBLE SpeakerHostPinSupportedDeviceFormats[]")
    modes = t.index("MODE_AND_DEFAULT_FORMAT SpeakerHostPinSupportedDeviceModes[]")
    modes_end = t.index("};", modes) + 2
    new_formats = (
        "KSDATAFORMAT_WAVEFORMATEXTENSIBLE SpeakerHostPinSupportedDeviceFormats[] =\n{\n"
        + "".join(formats)
        + "};\n\n"
    )
    # Everything between the formats and the modes (comments, declarations) is kept.
    between_start = t.index("};", start) + 2
    between = t[between_start:modes]
    new_modes = "MODE_AND_DEFAULT_FORMAT SpeakerHostPinSupportedDeviceModes[] =\n{\n" + "".join(
        f"    {{ STATIC_AUDIO_SIGNALPROCESSINGMODE_DEFAULT, &SpeakerHostPinSupportedDeviceFormats[{i}].DataFormat }},\n"
        for i in range(n)
    ) + "};"
    t = t[:start] + new_formats + between.lstrip("\n") + new_modes + t[modes_end:]

    t = re.sub(r"#define SPEAKER_DEVICE_MAX_CHANNELS\s+\d+", "#define SPEAKER_DEVICE_MAX_CHANNELS         12", t)
    t = re.sub(r"#define SPEAKER_HOST_MAX_CHANNELS\s+\d+", "#define SPEAKER_HOST_MAX_CHANNELS           12", t)
    t = re.sub(r"#define SPEAKER_HOST_MIN_SAMPLE_RATE\s+\d+", "#define SPEAKER_HOST_MIN_SAMPLE_RATE        44100", t)
    t = re.sub(r"#define SPEAKER_HOST_MAX_BITS_PER_SAMPLE\s+\d+", "#define SPEAKER_HOST_MAX_BITS_PER_SAMPLE    32", t)
    # Stream data range: up to 12 channels.
    rng = t.index("KSDATARANGE_AUDIO SpeakerPinDataRangesStream[]")
    seg_end = t.index("};", rng)
    seg = re.sub(r"\b2,(\s*// MaximumChannels)", r"12,\1", t[rng:seg_end], count=1)
    t = t[:rng] + seg + t[seg_end:]
    assert "12,       // MaximumChannels" in t or "12,\t" in t or "12," in seg, "channel range not patched"
    table.write_text(t)

    # Names and IDs.
    for p in list(root.rglob("*.inx")) + list(root.rglob("*.vcxproj")) + list(root.rglob("*.rc")):
        s, enc = read(p)
        s2 = s.replace("ROOT\\VirtualAudioDriver", "ROOT\\OpenSurroundAudio")
        s2 = re.sub(r"(?i)virtualaudiodriver\.sys", "OpenSurroundAudio.sys", s2)
        s2 = s2.replace("<TargetName>VirtualAudioDriver</TargetName>", "<TargetName>OpenSurroundAudio</TargetName>")
        s2 = s2.replace('"Virtual Audio Driver by MTT"', f'"{NAME}"')
        if s2 != s:
            write(p, s2, enc)
    inx = next(root.rglob("VirtualAudioDriver.inx"))
    inx.rename(inx.with_name("OpenSurroundAudio.inx"))
    for proj in root.rglob("*.vcxproj"):
        s, enc = read(proj)
        if "VirtualAudioDriver.inx" in s:
            write(proj, s.replace("VirtualAudioDriver.inx", "OpenSurroundAudio.inx"), enc)
    print(f"patched: {n} speaker formats (12-channel default), names -> {NAME}")


if __name__ == "__main__":
    main()
