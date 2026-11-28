#!/usr/bin/env python3
"""Regenerate OpenSUI desktop PNG and ICO icons using only the Python standard library."""

from __future__ import annotations

import binascii
import math
import struct
import zlib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
ICON_DIR = ROOT / "src-tauri" / "icons"
SOURCE = ICON_DIR / "icon.png"
PNG_SIGNATURE = b"\x89PNG\r\n\x1a\n"


def read_chunks(data: bytes):
    if not data.startswith(PNG_SIGNATURE):
        raise ValueError("source icon is not a PNG")
    offset = len(PNG_SIGNATURE)
    while offset + 12 <= len(data):
        length = struct.unpack(">I", data[offset : offset + 4])[0]
        kind = data[offset + 4 : offset + 8]
        payload = data[offset + 8 : offset + 8 + length]
        crc = struct.unpack(">I", data[offset + 8 + length : offset + 12 + length])[0]
        if binascii.crc32(kind + payload) & 0xFFFFFFFF != crc:
            raise ValueError(f"PNG chunk {kind!r} has an invalid CRC")
        yield kind, payload
        offset += 12 + length
        if kind == b"IEND":
            return
    raise ValueError("PNG ended before IEND")


def paeth(a: int, b: int, c: int) -> int:
    p = a + b - c
    pa = abs(p - a)
    pb = abs(p - b)
    pc = abs(p - c)
    if pa <= pb and pa <= pc:
        return a
    if pb <= pc:
        return b
    return c


def decode_rgba_png(path: Path):
    data = path.read_bytes()
    width = height = None
    compressed = bytearray()
    for kind, payload in read_chunks(data):
        if kind == b"IHDR":
            width, height, bit_depth, color_type, compression, png_filter, interlace = struct.unpack(
                ">IIBBBBB", payload
            )
            if (bit_depth, color_type, compression, png_filter, interlace) != (8, 6, 0, 0, 0):
                raise ValueError("source icon must be non-interlaced 8-bit RGBA PNG")
        elif kind == b"IDAT":
            compressed.extend(payload)
    if width is None or height is None:
        raise ValueError("source icon is missing IHDR")

    raw = zlib.decompress(bytes(compressed))
    stride = width * 4
    expected = height * (stride + 1)
    if len(raw) != expected:
        raise ValueError(f"unexpected PNG pixel stream length {len(raw)}, expected {expected}")

    rows = []
    previous = bytearray(stride)
    cursor = 0
    for _ in range(height):
        filter_type = raw[cursor]
        row = bytearray(raw[cursor + 1 : cursor + 1 + stride])
        cursor += stride + 1
        for index in range(stride):
            left = row[index - 4] if index >= 4 else 0
            up = previous[index]
            upper_left = previous[index - 4] if index >= 4 else 0
            if filter_type == 0:
                value = row[index]
            elif filter_type == 1:
                value = (row[index] + left) & 0xFF
            elif filter_type == 2:
                value = (row[index] + up) & 0xFF
            elif filter_type == 3:
                value = (row[index] + ((left + up) // 2)) & 0xFF
            elif filter_type == 4:
                value = (row[index] + paeth(left, up, upper_left)) & 0xFF
            else:
                raise ValueError(f"unsupported PNG filter {filter_type}")
            row[index] = value
        rows.append(bytes(row))
        previous = row
    return width, height, rows


def png_chunk(kind: bytes, payload: bytes) -> bytes:
    return (
        struct.pack(">I", len(payload))
        + kind
        + payload
        + struct.pack(">I", binascii.crc32(kind + payload) & 0xFFFFFFFF)
    )


def encode_rgba_png(width: int, height: int, rows: list[bytes]) -> bytes:
    raw = b"".join(b"\x00" + row for row in rows)
    ihdr = struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0)
    return (
        PNG_SIGNATURE
        + png_chunk(b"IHDR", ihdr)
        + png_chunk(b"IDAT", zlib.compress(raw, 9))
        + png_chunk(b"IEND", b"")
    )


def area_resize(width: int, height: int, rows: list[bytes], target: int):
    if width == target and height == target:
        return rows
    output = []
    x_scale = width / target
    y_scale = height / target
    for oy in range(target):
        sy0 = oy * y_scale
        sy1 = (oy + 1) * y_scale
        row = bytearray()
        for ox in range(target):
            sx0 = ox * x_scale
            sx1 = (ox + 1) * x_scale
            totals = [0.0, 0.0, 0.0, 0.0]
            weight_total = 0.0
            for sy in range(math.floor(sy0), math.ceil(sy1)):
                wy = max(0.0, min(sy1, sy + 1) - max(sy0, sy))
                if wy == 0.0:
                    continue
                for sx in range(math.floor(sx0), math.ceil(sx1)):
                    wx = max(0.0, min(sx1, sx + 1) - max(sx0, sx))
                    weight = wx * wy
                    if weight == 0.0:
                        continue
                    base = sx * 4
                    for channel in range(4):
                        totals[channel] += rows[sy][base + channel] * weight
                    weight_total += weight
            for channel in range(4):
                row.append(round(totals[channel] / weight_total))
        output.append(bytes(row))
    return output


def write_png(path: Path, width: int, height: int, rows: list[bytes], target: int):
    resized = area_resize(width, height, rows, target)
    path.write_bytes(encode_rgba_png(target, target, resized))
    return path.read_bytes()


def write_ico(path: Path, pngs: list[tuple[int, bytes]]):
    entries = []
    offset = 6 + 16 * len(pngs)
    for size, payload in pngs:
        entries.append(
            struct.pack(
                "<BBBBHHII",
                0 if size == 256 else size,
                0 if size == 256 else size,
                0,
                0,
                1,
                32,
                len(payload),
                offset,
            )
        )
        offset += len(payload)
    path.write_bytes(
        struct.pack("<HHH", 0, 1, len(pngs)) + b"".join(entries) + b"".join(payload for _, payload in pngs)
    )


def main():
    width, height, rows = decode_rgba_png(SOURCE)
    if width != height:
        raise ValueError("source icon must be square")

    png_256 = write_png(ICON_DIR / "128x128@2x.png", width, height, rows, 256)
    png_128 = write_png(ICON_DIR / "128x128.png", width, height, rows, 128)
    png_32 = write_png(ICON_DIR / "32x32.png", width, height, rows, 32)
    png_48_data = encode_rgba_png(48, 48, area_resize(width, height, rows, 48))
    png_16_data = encode_rgba_png(16, 16, area_resize(width, height, rows, 16))
    write_ico(
        ICON_DIR / "icon.ico",
        [(16, png_16_data), (32, png_32), (48, png_48_data), (256, png_256)],
    )
    print("generated 32x32.png, 128x128.png, 128x128@2x.png, and icon.ico")


if __name__ == "__main__":
    main()
