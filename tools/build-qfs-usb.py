#!/usr/bin/env python3
"""Assemble a UEFI GPT disk from a FAT ESP and an offline-validated QFS root.

Never opens a block device. The caller must validate the boot staging and QFS
userspace with the existing Mirage validators before invoking this tool.
"""
import argparse
import os
from pathlib import Path
import stat
import struct
import tempfile
import uuid
import zlib

SECTOR = 512
ALIGN = 2048
ENTRIES = 128
ENTRY_SIZE = 128
TABLE_SECTORS = ENTRIES * ENTRY_SIZE // SECTOR
ESP_TYPE = uuid.UUID('c12a7328-f81f-11d2-ba4b-00a0c93ec93b')
QFS_TYPE = uuid.UUID('4d495251-4653-4d52-8952-4f4f54000001')


def aligned(n):
    return (n + ALIGN - 1) // ALIGN * ALIGN


def regular_size(path):
    info = path.stat()
    if not stat.S_ISREG(info.st_mode) or not info.st_size or info.st_size % SECTOR:
        raise ValueError(f'{path}: expected a nonempty sector-aligned regular file')
    return info.st_size


def entry(kind, first, last, name):
    label = name.encode('utf-16le').ljust(72, b'\0')
    return struct.pack('<16s16sQQQ72s', kind.bytes_le, uuid.uuid4().bytes_le,
                       first, last, 0, label)


def header(current, backup, last_usable, table_lba, guid, table_crc):
    data = bytearray(SECTOR)
    struct.pack_into('<8sIIIIQQQQ16sQIII', data, 0, b'EFI PART', 0x10000, 92,
                     0, 0, current, backup, 2 + TABLE_SECTORS, last_usable,
                     guid.bytes_le, table_lba, ENTRIES, ENTRY_SIZE, table_crc)
    struct.pack_into('<I', data, 16, zlib.crc32(data[:92]))
    return data


def copy_sparse(src, dst, offset, size):
    dst.seek(offset)
    with src.open('rb') as input_file:
        remaining = size
        while remaining:
            chunk = input_file.read(min(remaining, 4 * 1024 * 1024))
            if not chunk:
                raise ValueError(f'{src}: shortened during build')
            if chunk.count(0) == len(chunk):
                dst.seek(len(chunk), os.SEEK_CUR)
            else:
                dst.write(chunk)
            remaining -= len(chunk)
        if input_file.read(1):
            raise ValueError(f'{src}: grew during build')


def build(esp, root, output, disk_bytes=None):
    if output.resolve() in (esp.resolve(), root.resolve()):
        raise ValueError('output must not replace an input')
    if output.exists() and not stat.S_ISREG(output.stat().st_mode):
        raise ValueError('output must be a regular image file')
    esp_bytes, root_bytes = regular_size(esp), regular_size(root)
    with esp.open('rb') as f:
        boot = f.read(SECTOR)
    if boot[510:512] != b'\x55\xaa' or boot[82:90] != b'FAT32   ':
        raise ValueError('ESP is not FAT32')
    with root.open('rb') as f:
        sb = f.read(SECTOR)
    if sb[:8] != b'MIRQFS\0\0' or struct.unpack_from('<H', sb, 10)[0] != SECTOR:
        raise ValueError('root is not a 512-byte-sector QFS image')
    volume_sectors = struct.unpack_from('<Q', sb, 48)[0]
    if not 0 < volume_sectors <= root_bytes // SECTOR:
        raise ValueError('QFS volume geometry exceeds its image')
    esp_start = ALIGN
    esp_end = esp_start + esp_bytes // SECTOR - 1
    root_start = aligned(esp_end + 1)
    root_end = root_start + root_bytes // SECTOR - 1
    minimum = root_end + TABLE_SECTORS + 2
    if disk_bytes is not None:
        if disk_bytes % SECTOR:
            raise ValueError('disk size must be divisible by 512')
        sectors = disk_bytes // SECTOR
    else:
        sectors = aligned(minimum)
    if not minimum <= sectors <= 0xffffffff:
        raise ValueError('disk is too small, or exceeds the current USB READ(10) limit')
    last_usable = sectors - TABLE_SECTORS - 2
    table = (entry(ESP_TYPE, esp_start, esp_end, 'Mirage EFI') +
             entry(QFS_TYPE, root_start, root_end, 'Mirage QFS root')).ljust(TABLE_SECTORS * SECTOR, b'\0')
    table_crc = zlib.crc32(table)
    disk_guid = uuid.uuid4()
    mbr = bytearray(SECTOR)
    struct.pack_into('<B3sB3sII', mbr, 446, 0, b'\x00\x02\x00', 0xee,
                     b'\xff\xff\xff', 1, sectors - 1)
    mbr[510:512] = b'\x55\xaa'
    output.parent.mkdir(parents=True, exist_ok=True)
    fd, name = tempfile.mkstemp(prefix=output.name + '.', dir=output.parent)
    try:
        with os.fdopen(fd, 'w+b') as image:
            image.truncate(sectors * SECTOR)
            image.write(mbr)
            image.write(header(1, sectors - 1, last_usable, 2, disk_guid, table_crc))
            image.write(table)
            copy_sparse(esp, image, esp_start * SECTOR, esp_bytes)
            copy_sparse(root, image, root_start * SECTOR, root_bytes)
            image.seek((sectors - 1 - TABLE_SECTORS) * SECTOR)
            image.write(table)
            image.write(header(sectors - 1, 1, last_usable, sectors - 1 - TABLE_SECTORS, disk_guid, table_crc))
            image.flush()
            os.fsync(image.fileno())
        os.replace(name, output)
    finally:
        if os.path.exists(name):
            os.unlink(name)
    print(f'{output}: {sectors * SECTOR} bytes; ESP LBA {esp_start}; QFS LBA {root_start}')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--esp', required=True, type=Path)
    parser.add_argument('--root', required=True, type=Path)
    parser.add_argument('--output', required=True, type=Path)
    parser.add_argument('--disk-bytes', type=int)
    args = parser.parse_args()
    try:
        build(args.esp, args.root, args.output, args.disk_bytes)
    except (ValueError, OSError) as err:
        parser.exit(1, f'build-qfs-usb: {err}\n')


if __name__ == '__main__':
    main()
