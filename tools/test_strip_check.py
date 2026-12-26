#!/usr/bin/env python3
"""tools/strip_check.py over files made here, a few hundred bytes each, by
hand: for each kind -- an ELF executable, PIE and shared library, a static
library's objects, a Mach-O executable, dylib and fat file, a PE, the
browser module -- what its rule takes and each thing it refuses, named
with the file; every header that runs past its file or lies refused by
name, never a traceback; the archives a release ships, opened to what they
hold; a symbols asset passed over and a path holding no binary refused.
Then `--tie`, a binary held to its symbols by build id, UUID and PDB GUID
and age, and `--same`, the shipped copy held to the profile's build but
for its build id. Last, the workflows: each place the check and
tools/symbols.sh must run, running them.

    python3 tools/test_strip_check.py
"""

import contextlib
import gzip
import importlib.util
import io
import lzma
import os
import pathlib
import struct
import tarfile
import tempfile
import unittest
import zipfile

HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parent


def module(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    made = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(made)
    return made


sc = module("strip_check", HERE / "strip_check.py")
wc = module("workflow_check", HERE / "workflow_check.py")


# --- the fixtures --------------------------------------------------------

def pad(b, n=8):
    return b + b"\0" * (-len(b) % n)


def elf(e_type=2, sections=(), interp=False, pie=False, build_id=None):
    """A 64-bit little-endian ELF: `sections` as (name, type, flags, data)."""
    sections = list(sections)
    if build_id is not None:
        note = struct.pack("<III", 4, len(build_id), 3) + b"GNU\0" + build_id
        sections.insert(0, (".note.gnu.build-id", 7, 2, note))
    if pie:
        sections.append((".dynamic", 6, 3, struct.pack("<qQqQ", 0x6FFFFFFB, 0x08000000, 0, 0)))
    names = b"\0"
    body = bytearray(64)
    placed = []
    for name, typ, flags, data in sections:
        body = bytearray(pad(bytes(body)))
        placed.append((len(names), typ, flags, len(body), len(data)))
        names += name.encode() + b"\0"
        body += data
    shstr_name = len(names)
    names += b".shstrtab\0"
    shstr_off = len(body)
    body += names
    phdrs = []
    if interp:
        phdrs.append(struct.pack("<IIQQQQQQ", 3, 4, 0, 0, 0, 0, 0, 1))
    if pie:
        dyn = next(p for p, s in zip(placed, sections) if s[0] == ".dynamic")
        phdrs.append(struct.pack("<IIQQQQQQ", 2, 6, dyn[3], 0, 0, dyn[4], dyn[4], 8))
    body = bytearray(pad(bytes(body)))
    phoff = len(body) if phdrs else 0
    for p in phdrs:
        body += p
    body = bytearray(pad(bytes(body)))
    shoff = len(body)
    body += b"\0" * 64
    for name, typ, flags, off, size in placed:
        body += struct.pack("<IIQQQQIIQQ", name, typ, flags, 0x1000 + off, off, size, 0, 0, 8, 0)
    body += struct.pack("<IIQQQQIIQQ", shstr_name, 3, 0, 0, shstr_off, len(names), 0, 0, 1, 0)
    head = b"\x7fELF" + bytes([2, 1, 1, 0]) + b"\0" * 8
    head += struct.pack("<HHIQQQIHHHHHH", e_type, 0xB7, 1, 0, phoff, shoff, 0, 64, 56, len(phdrs), 64,
                        len(placed) + 2, len(placed) + 1)
    body[:64] = head
    return bytes(body)


TEXT = (".text", 1, 6, b"\x90" * 32)
SYMTAB = (".symtab", 2, 0, b"\0" * 48)
DYNSYM = (".dynsym", 11, 2, b"\0" * 48)
DEBUG = (".debug_info", 1, 0, b"\1" * 40)


def macho(filetype=2, segments=(), symbols=(), uuid=None, cpu=0x100000C):
    """A 64-bit little-endian Mach-O: `segments` as (name, [section names]),
    `symbols` as (name, n_type, n_desc)."""
    cmds = []
    for seg, sects in segments:
        body = struct.pack("<II16sQQQQIIII", 0x19, 72 + 80 * len(sects), seg.encode(), 0, 0, 0, 0, 7, 5, len(sects), 0)
        for s in sects:
            body += struct.pack("<16s16sQQIIIIIIII", s.encode(), seg.encode(), 0, 8, 0, 0, 0, 0, 0, 0, 0, 0)
        cmds.append(body)
    if uuid is not None:
        cmds.append(struct.pack("<II", 0x1B, 24) + uuid)
    tail = b""
    if symbols:
        strtab = b"\0"
        table = b""
        for name, n_type, n_desc in symbols:
            table += struct.pack("<IBBHQ", len(strtab), n_type, 1 if n_type & 0x0E else 0, n_desc, 0)
            strtab += name.encode() + b"\0"
        cmds.append(b"SYMTAB")  # placed below, once the offsets are known
        tail = (table, strtab)
    sizeofcmds = sum(len(c) if c != b"SYMTAB" else 24 for c in cmds)
    head = struct.pack("<IiIIIII", 0xFEEDFACF, cpu, 0, filetype, len(cmds), sizeofcmds, 0) + b"\0" * 4
    out = head
    start = 32 + sizeofcmds
    for c in cmds:
        if c == b"SYMTAB":
            table, strtab = tail
            out += struct.pack("<IIIIII", 0x2, 24, start, len(symbols), start + len(table), len(strtab))
        else:
            out += c
    if tail:
        out += tail[0] + tail[1]
    return out


def fat(*slices):
    head = struct.pack(">II", 0xCAFEBABE, len(slices))
    off = 4096
    body = b""
    for cpu, data in slices:
        head += struct.pack(">iIIII", cpu, 0, off + len(body), len(data), 12)
        body += data + b"\0" * (-len(data) % 4096)
    return head + b"\0" * (4096 - len(head)) + body


def pe(codeview=None, symbols=0, dll=False, sections=(), form=b"RSDS", second=False):
    """A PE32+ with one section, .rdata, holding the debug directory and,
    where given, a CodeView record of `form` naming `codeview` -- the
    directory's second entry if `second` -- then `sections`, names alone."""
    rdata = bytearray(0x200)
    cv = b""
    if codeview is not None:
        rec = form + bytes(range(16)) + struct.pack("<I", 1) + codeview.encode() + b"\0"
        rdata[0x40:0x40 + len(rec)] = rec
        cv = struct.pack("<IIHHIIII", 0, 0, 0, 0, 2, len(rec), 0x1040, 0x400 + 0x40)
    other = struct.pack("<IIHHIIII", 0, 0, 0, 0, 12, 20, 0x1100, 0x500)
    debug = other + cv if second else cv + other
    rdata[0:len(debug)] = debug
    mz = b"MZ" + b"\0" * 58 + struct.pack("<I", 0x40)
    coff = struct.pack("<HHIIIHH", 0x8664, 1 + len(sections), 0, 0x600 if symbols else 0, symbols, 240,
                       0x2022 if dll else 0x22)
    opt = bytearray(240)
    struct.pack_into("<H", opt, 0, 0x20B)
    struct.pack_into("<I", opt, 108, 16)
    struct.pack_into("<II", opt, 112 + 6 * 8, 0x1000, len(debug))
    sect = struct.pack("<8sIIIIIIHHI", b".rdata", 0x200, 0x1000, 0x200, 0x400, 0, 0, 0, 0, 0x40000040)
    for i, name in enumerate(sections):
        sect += struct.pack("<8sIIIIIIHHI", name.encode(), 0, 0x2000 + 0x1000 * i, 0, 0, 0, 0, 0, 0, 0x42000040)
    head = mz + b"PE\0\0" + coff + bytes(opt) + sect
    return head + b"\0" * (0x400 - len(head)) + bytes(rdata)


def uleb(n):
    out = b""
    while True:
        b, n = n & 0x7F, n >> 7
        out += bytes([b | (0x80 if n else 0)])
        if not n:
            return out


def wasm(*custom):
    out = b"\0asm\1\0\0\0"
    out += b"\1" + uleb(4) + b"\1\x60\0\0"  # a type section
    for name in custom:
        body = uleb(len(name)) + name.encode() + b"payload"
        out += b"\0" + uleb(len(body)) + body
    return out


def ar(*members, bsd=False):
    out = b"!<arch>\n"
    for name, data in members:
        if bsd:
            head = f"#1/{len(name)}".ljust(16).encode()
            data = name.encode() + data
        else:
            head = (name + "/").ljust(16).encode()
        out += head + "0".ljust(12).encode() + "0".ljust(6).encode() * 2 + "644".ljust(8).encode()
        out += str(len(data)).ljust(10).encode() + b"`\n" + data
        out += b"\n" if len(data) % 2 else b""
    return out


def tar_gz(files, mode="w:gz"):
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode=mode) as t:
        for name, data in files:
            info = tarfile.TarInfo(name)
            info.size = len(data)
            t.addfile(info, io.BytesIO(data))
    return buf.getvalue()


def zip_of(files, links=()):
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w") as z:
        for name, data in files:
            z.writestr(name, data)
        for name, target in links:
            info = zipfile.ZipInfo(name)
            info.external_attr = 0o120777 << 16
            z.writestr(info, target)
    return buf.getvalue()


def rpm(files, compress=gzip.compress):
    cpio = b""
    for name, data in list(files) + [("TRAILER!!!", b"")]:
        mode = 0o100755 if data else 0
        n = name.encode() + b"\0"
        head = b"070701" + b"".join(f"{v:08x}".encode() for v in (0, mode, 0, 0, 1, 0, len(data), 0, 0, 0, 0,
                                                                     len(n), 0))
        cpio += head + n
        cpio += b"\0" * (-len(cpio) % 4) + data
        cpio += b"\0" * (-len(cpio) % 4)
    header = b"\x8e\xad\xe8\x01" + b"\0" * 4 + struct.pack(">II", 0, 0)
    sig = header + b"\0" * (-len(header) % 8)
    return b"\xed\xab\xee\xdb" + b"\0" * 92 + sig + header + compress(cpio)


def central(z, at, value, fmt="<H"):
    """The zip `z` with the first central directory entry's field at `at`
    set to `value`: what zipfile reads an entry's flags and method from."""
    out = bytearray(z)
    struct.pack_into(fmt, out, z.find(b"PK\1\2") + at, value)
    return bytes(out)


def pdb(guid, age):
    """An MSF 7.00 file of 512-byte blocks whose info stream (stream 1)
    says `guid` and `age`."""
    bs = 512
    blocks = [b"\0" * bs for _ in range(5)]
    blocks[0] = (b"Microsoft C/C++ MSF 7.00\r\n\x1aDS\0\0\0" + struct.pack("<IIIIII", bs, 1, 5, 16, 0, 2)).ljust(bs, b"\0")
    blocks[2] = struct.pack("<I", 3).ljust(bs, b"\0")
    blocks[3] = struct.pack("<IIII", 2, 0, 28, 4).ljust(bs, b"\0")
    blocks[4] = (struct.pack("<III", 20000404, 0, age) + guid).ljust(bs, b"\0")
    return b"".join(blocks)


class Case(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.addCleanup(self.dir.cleanup)

    def file(self, name, data):
        path = os.path.join(self.dir.name, name)
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "wb") as f:
            f.write(data)
        return path

    def check(self, *paths):
        lines = []
        bad = sc.check_paths(paths, lines.append)
        return bad, "\n".join(lines)

    def passes(self, name, data, *says):
        bad, out = self.check(self.file(name, data))
        self.assertEqual(bad, 0, out)
        for s in says:
            self.assertIn(s, out)
        return out

    def refused(self, name, data, *says):
        bad, out = self.check(self.file(name, data))
        self.assertGreater(bad, 0, out)
        self.assertIn(f"strip_check: {os.path.join(self.dir.name, name)}", out)
        self.assertNotIn("Traceback", out)
        for s in says:
            self.assertIn(s, out)
        return out


class Elf(Case):
    def test_an_executable_holds_no_debug_section_and_no_symtab(self):
        self.passes("exe", elf(2, [TEXT]), "ELF executable")
        self.refused("exe", elf(2, [TEXT, DEBUG]), "debug information: .debug_info (40 bytes)")
        self.refused("exe", elf(2, [TEXT, (".zdebug_line", 1, 0, b"x")]), ".zdebug_line")
        self.refused("exe", elf(2, [TEXT, SYMTAB]), "a symbol table, .symtab (48 bytes)")
        self.refused("exe", elf(2, [TEXT, (".gnu_debugdata", 1, 0, b"x")]), "debug information: .gnu_debugdata")
        self.refused("exe", elf(2, [TEXT, (".stab", 1, 0, b"x")]), "debug information: .stab")

    def test_a_pie_is_an_executable(self):
        # A static PIE has no interpreter: DF_1_PIE says what it is.
        self.refused("pie", elf(3, [TEXT, SYMTAB], pie=True), "ELF executable: a symbol table")
        self.refused("dyn", elf(3, [TEXT, SYMTAB], interp=True), "ELF executable: a symbol table")

    def test_a_shared_library_keeps_its_dynsym(self):
        self.passes("lib.so", elf(3, [TEXT, DYNSYM]), "ELF shared library")
        self.refused("lib.so", elf(3, [TEXT, DYNSYM, SYMTAB]), "ELF shared library", ".symtab")
        self.refused("lib.so", elf(3, [TEXT, DYNSYM, DEBUG]), "debug information")

    def test_headers_that_run_past_the_file(self):
        good = elf(2, [TEXT, DEBUG])
        self.refused("cut", good[:-10], "section header", "runs past the end")
        lying = bytearray(good)
        struct.pack_into("<H", lying, 0x3E, 40)  # e_shstrndx past the headers
        self.refused("lying", bytes(lying), "the section names' table is section 40")
        far = bytearray(good)
        struct.pack_into("<Q", far, 0x28, len(good) + 100)  # e_shoff past the end
        self.refused("far", bytes(far), "section headers", "runs past the end")
        self.refused("short", good[:20], "the ELF header")

    def test_a_section_name_outside_its_table(self):
        good = elf(2, [TEXT])
        shoff = struct.unpack_from("<Q", good, 0x28)[0]
        outside = bytearray(good)
        struct.pack_into("<I", outside, shoff + 64, 0xFFFF)  # .text's name
        self.refused("exe", bytes(outside), "section 1's name at", "is outside its table")
        unended = bytearray(good)
        unended[good.index(b".shstrtab\0") + 9] = ord("x")  # the table's last NUL
        self.refused("exe", bytes(unended), "runs past its table")


class StaticLibrary(Case):
    OBJ = elf(1, [TEXT, SYMTAB])

    def test_its_objects_keep_their_symbols_and_no_debug(self):
        self.passes("libx.a", ar(("a.o", self.OBJ), ("b.o", self.OBJ)), "static library of 2 objects")
        self.passes("libx.a", ar(("a.o", self.OBJ), bsd=True), "static library of 1 objects")
        out = self.refused("libx.a", ar(("a.o", self.OBJ), ("b.o", elf(1, [TEXT, SYMTAB, DEBUG]))),
                           "1 of its objects hold debug information, the first b.o")
        self.assertEqual(out.count("strip_check:"), 1, out)

    def test_a_member_past_the_file(self):
        whole = ar(("a.o", self.OBJ))
        self.refused("libx.a", whole[:-30], "member a.o", "runs past the end")
        self.refused("libx.a", whole[:30], "a member's header")


class MachO(Case):
    UUID = bytes(range(16))

    def test_an_executable_keeps_what_dyld_reads_alone(self):
        ok = macho(2, [("__TEXT", ["__text"])],
                   [("__mh_execute_header", 0x0F, 0x10), ("_malloc", 0x01, 0)])
        self.passes("exe", ok, "Mach-O executable, arm64")
        self.refused("exe", macho(2, [("__TEXT", ["__text"])], [("_helper", 0x0E, 0)]),
                     "1 defined symbols the dynamic linker does not read, _helper")
        self.refused("exe", macho(2, [("__TEXT", ["__text"])], [("/tmp/x.o", 0x66, 0)]),
                     "a STABS debug map, 1 entries")
        self.refused("exe", macho(2, [("__TEXT", ["__text"]), ("__DWARF", ["__debug_info"])]),
                     "debug information: __DWARF,__debug_info (8 bytes)")
        self.refused("exe", macho(2, [("__TEXT", ["__text", "__apple_names"])]),
                     "debug information: __TEXT,__apple_names")
        # What Apple's `strip` leaves in an executable that imports: a
        # marker, no debug map.
        self.passes("exe", macho(2, [("__TEXT", ["__text"])], [("__mh_execute_header", 0x0F, 0x10),
                                                              ("_puts", 0x01, 0), ("radr://5614542", 0x3C, 0)]))
        self.refused("exe", macho(2, [("__TEXT", ["__text"])], [("radr://1", 0x3C, 0)]), "a STABS debug map")
        self.refused("exe", macho(2, [("__TEXT", ["__text"])], [("radr://5614542", 0x24, 0)]), "a STABS debug map")
        self.refused("exe", macho(2, [("__TEXT", ["__text"]), ("__DWARF", [])]), "debug information: __DWARF (0 bytes)")

    def test_a_kind_that_ships_in_nothing(self):
        self.refused("exe", macho(10, uuid=bytes(16)), "a Mach-O dSYM companion, which ships in nothing")
        self.refused("exe", macho(99), "Mach-O of file type 99")

    def test_a_dylib_keeps_its_exports(self):
        self.passes("lib.dylib", macho(6, [("__TEXT", ["__text"])], [("_fennec_open", 0x0F, 0)]), "Mach-O dylib")
        self.refused("lib.dylib", macho(6, [("__TEXT", ["__text"])], [("_inner", 0x0E, 0)]),
                     "1 local symbols, _inner")

    def test_an_object_holds_no_debug_section(self):
        obj = macho(1, [("", ["__text"])], [("_inner", 0x0E, 0)])
        self.passes("lib.a", ar(("a.o", obj)), "Mach-O object")
        dwarf = macho(1, [("", ["__text"]), ("__DWARF", ["__debug_line"])])
        self.refused("lib.a", ar(("a.o", dwarf)), "debug information: __DWARF,__debug_line")

    def test_each_slice_of_a_fat_file(self):
        out = self.passes("fat", fat((0x100000C, macho(6, [("__TEXT", ["__text"])])),
                                     (0x1000007, macho(6, [("__TEXT", ["__text"])], cpu=0x1000007))))
        self.assertIn("fat[arm64]", out)
        self.assertIn("fat[x86_64]", out)
        self.refused("fat", fat((0x100000C, macho(2, [("__DWARF", ["__debug_info"])]))), "fat[arm64]")
        lying = bytearray(fat((0x100000C, macho(6))))
        struct.pack_into(">I", lying, 16, 1 << 30)  # the slice's offset
        self.refused("fat", bytes(lying), "fat slice 0")
        # A slice that is the fat file itself: refused, never a recursion.
        itself = bytearray(fat((0x100000C, macho(6))))
        struct.pack_into(">II", itself, 16, 0, len(itself))
        self.refused("fat", bytes(itself), "fat slice arm64 at 0 is neither a thin Mach-O nor a static library")

    def test_a_fat_static_library(self):
        obj = macho(1, [("", ["__text"])], [("_inner", 0x0E, 0)])
        self.passes("lib.a", fat((0x100000C, ar(("a.o", obj)))), "lib.a[arm64]: static library of 1 objects")

    def test_a_java_class_is_no_fat_file(self):
        bad, out = self.check(self.file("A.class", b"\xca\xfe\xba\xbe\0\0\0\x34" + b"\0" * 64))
        self.assertIn("holds no executable, library or module", out)

    def test_headers_that_run_past_the_file(self):
        good = macho(2, [("__TEXT", ["__text"])], [("_malloc", 0x01, 0)])
        lying = bytearray(good)
        struct.pack_into("<I", lying, 20, 1 << 20)  # sizeofcmds
        self.refused("exe", bytes(lying), "load commands of 1048576 bytes")
        self.refused("exe", good[:-12], "runs past")
        nsects = bytearray(good)
        struct.pack_into("<I", nsects, 32 + 64, 900)
        self.refused("exe", bytes(nsects), "names 900 sections")


class Pe(Case):
    def test_an_executable_names_its_pdb_by_its_name_alone(self):
        self.passes("x.exe", pe("fennec_server.pdb"), "PE executable")
        self.passes("x.exe", pe(None), "PE executable")
        self.refused("x.exe", pe("D:\\a\\fennecdb\\target\\release\\deps\\fennec_server.pdb"),
                     "naming the build machine's path D:\\a\\fennecdb")
        self.refused("x.exe", pe("/home/runner/x.pdb"), "build machine's path")
        self.passes("x.dll", pe("x.pdb", dll=True), "PE DLL")

    def test_no_coff_symbol_table(self):
        self.refused("x.exe", pe("x.pdb", symbols=12), "a COFF symbol table, 12 symbols")

    def test_no_debug_section_and_every_codeview_record_read(self):
        self.passes("x.exe", pe("x.pdb", sections=[".text", ".reloc"]))
        self.refused("x.exe", pe("x.pdb", sections=[".debug_i"]), "debug sections: .debug_i")
        self.refused("x.exe", pe("x.pdb", sections=["/4"]), "debug sections: /4")  # a long name, mingw's DWARF
        self.refused("x.exe", pe("x.pdb", form=b"NB10"), "a CodeView record of form b'NB10'")
        self.refused("x.exe", pe("C:\\b\\x.pdb", second=True), "build machine's path C:\\b\\x.pdb")

    def test_headers_that_run_past_the_file(self):
        good = pe("x.pdb")
        lying = bytearray(good)
        struct.pack_into("<I", lying, 0x3C, len(good) + 8)
        self.refused("x.exe", bytes(lying), "the PE signature")
        nowhere = bytearray(good)
        struct.pack_into("<I", nowhere, 0x40 + 24 + 112 + 48, 0x9000)
        self.refused("x.exe", bytes(nowhere), "the debug directory at RVA 0x9000", "is in no section")
        record = bytearray(good)
        struct.pack_into("<I", record, 0x400 + 24, 1 << 20)  # the record's size
        self.refused("x.exe", bytes(record), "a CodeView record")
        self.refused("x.exe", good[:0x300], "the debug directory at 1024")
        self.refused("x.exe", good[:0x150], "section headers")
        dirs = bytearray(good)
        struct.pack_into("<I", dirs, 0x40 + 24 + 108, 1000)  # NumberOfRvaAndSizes
        self.refused("x.exe", bytes(dirs), "1000 data directories, past the optional header's 240 bytes")


class Module(Case):
    def test_no_custom_section_but_what_make_wasm_leaves(self):
        self.assertEqual(sc.MODULE, frozenset())
        self.passes("fennec.wasm", wasm(), "WebAssembly module")
        for name in ("name", "producers", "target_features", ".debug_info", "sourceMappingURL"):
            self.refused("fennec.wasm", wasm(name), f"custom section `{name}`")

    def test_lengths_that_run_past_the_module(self):
        good = wasm("name")
        self.refused("fennec.wasm", good[:-3], "runs past the end")
        self.refused("fennec.wasm", good[:8] + b"\0\xff\xff\xff\xff\xff", "longer than five bytes")
        self.refused("fennec.wasm", wasm() + b"\0\x03\x7fab", "name of 127 bytes")
        self.refused("fennec.wasm", b"\0asm\2\0\0\0", "another version")


class Archives(Case):
    def test_a_tarball_a_zip_a_deb_and_an_rpm_are_opened(self):
        exe, dirty = elf(2, [TEXT]), elf(2, [TEXT, SYMTAB])
        self.passes("a.tar.gz", tar_gz([("a/fennec", exe), ("a/README.md", b"text")]), "a.tar.gz!a/fennec")
        self.refused("a.tar.gz", tar_gz([("a/fennec", dirty)]), "a.tar.gz!a/fennec: ELF executable: a symbol table")
        self.passes("a.zip", zip_of([("a/x.exe", pe("x.pdb"))], links=[("a/link", "x.exe")]), "a.zip!a/x.exe")
        deb = ar(("debian-binary", b"2.0\n"), ("control.tar.gz", tar_gz([("control", b"x")])),
                 ("data.tar.gz", tar_gz([("./usr/bin/fennec", dirty)])))
        self.refused("p.deb", deb, "p.deb!data.tar.gz!./usr/bin/fennec")
        self.refused("p.rpm", rpm([("./usr/bin/fennec", dirty)]), "p.rpm!./usr/bin/fennec")
        self.passes("p.rpm", rpm([("./usr/bin/fennec", exe)]), "p.rpm!./usr/bin/fennec: ELF executable")
        aar = zip_of([("jni/arm64-v8a/libfennec_ffi.so", elf(3, [TEXT, DYNSYM])), ("classes.jar", zip_of([("A.class", b"\xca\xfe\xba\xbe\0\0\0\x34")]))])
        self.passes("x.aar", aar, "x.aar!jni/arm64-v8a/libfennec_ffi.so: ELF shared library",
                    "none " + os.path.join(self.dir.name, "x.aar!classes.jar"))
        for mode in ("w:xz", "w:bz2", "w"):
            self.refused("a.tar", tar_gz([("a/fennec", dirty)], mode), "a.tar!a/fennec: ELF executable")
        self.refused("p.rpm", rpm([("./usr/bin/fennec", dirty)], lzma.compress), "p.rpm!./usr/bin/fennec")

    def test_an_archive_this_check_cannot_read_is_refused(self):
        exe, dirty = elf(2, [TEXT]), elf(2, [TEXT, SYMTAB])
        zstd = b"\x28\xb5\x2f\xfd" + b"\0" * 64
        deb = ar(("debian-binary", b"2.0\n"), ("data.tar.zst", zstd))
        self.refused("p.deb", deb, "compressed as zstd, which this check does not read")
        self.refused("a.tar.zst", zstd, "compressed as zstd")
        z = zip_of([("a/fennec", dirty), ("b/fennec", exe)])
        self.refused("a.zip", central(z, 8, 1), "the archive does not open", "encrypted")  # its flags
        self.refused("a.zip", central(z, 10, 99), "the archive does not open")  # its method
        self.refused("a.zip", central(z, 42, 1 << 31, "<I"), "the archive does not open")  # its header's offset
        self.refused("a.tar.gz", gzip.compress(b"not a tarball"), "a gzip stream holding no tarball")
        # Inside another, a tarball cut short is refused: only a compressed
        # file holding no tarball at all is a file like any other.
        self.refused("a.tar.gz", tar_gz([("a/inner.tar.gz", tar_gz([("fennec", exe)])[:-20])]),
                     "the archive does not open")

    def test_an_archive_holding_no_binary_says_so(self):
        # In a directory beside a binary, a tarball with none is named in a
        # line of its own, never passed over in silence.
        self.file("dist/fennec", elf(2, [TEXT]))
        self.file("dist/notes.tar.gz", tar_gz([("README", b"text")]))
        bad, out = self.check(os.path.join(self.dir.name, "dist"))
        self.assertEqual(bad, 0, out)
        self.assertIn("none " + os.path.join(self.dir.name, "dist", "notes.tar.gz") + ": an archive of 1 files", out)
        deb = ar(("debian-binary", b"2.0\n"), ("data.tar.gz", tar_gz([("./usr/share/doc/x", b"text")])))
        bad, out = self.check(self.file("p.deb", deb))
        self.assertEqual(bad, 1, out)
        self.assertIn("p.deb!data.tar.gz: an archive of 1 files", out)
        self.assertIn("p.deb: an ar archive holding no object, executable, library or module", out)
        self.assertIn("p.deb: holds no executable, library or module", out)
        # A zip's symbolic link is no file of it.
        bad, out = self.check(self.file("l.zip", zip_of([("README", b"text")], links=[("a/link", "README")])))
        self.assertIn("l.zip: an archive of 1 files", out)

    def test_an_rpm_mode_past_its_type(self):
        # The 32 bits of a cpio mode as written: S_ISREG overflows on them.
        rec = rpm([("./usr/bin/fennec", elf(2, [TEXT]))], lambda c: c)
        cpio = rec[rec.index(b"070701"):]
        lying = b"070701" + b"0" * 8 + b"f00081ed" + cpio[22:]
        self.assertEqual([n for n, _ in sc.cpio_members(sc.Blob("x", lying))], ["./usr/bin/fennec"])

    def test_an_archive_that_does_not_open(self):
        self.refused("a.tar.gz", b"\x1f\x8b" + b"\0" * 40, "the archive does not open")
        self.refused("p.rpm", b"\xed\xab\xee\xdb" + b"\0" * 92, "the signature header")
        # Inside another, a .gz that holds no tarball is a file like any other.
        self.passes("a.tar.gz", tar_gz([("a/fennec", elf(2, [TEXT])), ("a/page.html.gz", gzip.compress(b"<p>"))]))

    def test_a_symbols_asset_is_passed_over_and_a_path_without_binaries_fails(self):
        path = self.file("fennec-v1.0.0-x86_64-unknown-linux-musl-symbols.tar.xz", b"anything")
        bad, out = self.check(path)
        self.assertEqual(bad, 0, out)
        self.assertIn("a symbols asset", out)
        bad, out = self.check(self.file("notes.tar.gz", tar_gz([("README", b"text")])))
        self.assertEqual(bad, 1)
        self.assertIn("holds no executable, library or module", out)
        bad, out = self.check(os.path.join(self.dir.name, "missing"))
        self.assertEqual(bad, 1)
        self.assertIn("no such file", out)

    def test_a_directory_is_walked(self):
        self.file("d/x/fennec", elf(2, [TEXT]))
        self.file("d/y/fennec.wasm", wasm("name"))
        bad, out = self.check(os.path.join(self.dir.name, "d"))
        self.assertEqual(bad, 1, out)
        self.assertIn("x/fennec: ELF executable", out)

    def test_the_command_line(self):
        self.assertEqual(sc.main([]), 2)
        self.assertEqual(sc.main(["--tie", "a"]), 2)
        self.assertEqual(sc.main(["--same", "a"]), 2)
        good, dirty = self.file("good", elf(2, [TEXT])), self.file("dirty", elf(2, [TEXT, SYMTAB]))
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            self.assertEqual(sc.main([good]), 0)
            self.assertEqual(sc.main([good, dirty]), 1)
            self.assertEqual(sc.main([os.path.join(self.dir.name, "missing")]), 1)
        self.assertIn("strip_check: " + dirty, out.getvalue())


class Tie(Case):
    def test_an_elf_by_its_build_id(self):
        exe = self.file("fennec", elf(2, [TEXT], build_id=b"\1" * 20))
        self.assertIsNone(sc.tie(exe, self.file("fennec.debug", elf(2, [TEXT, SYMTAB], build_id=b"\1" * 20))))
        other = self.file("other.debug", elf(2, [TEXT, SYMTAB], build_id=b"\2" * 20))
        self.assertIn("build id is 0101", sc.tie(exe, other))
        bare = self.file("bare.debug", elf(2, [TEXT, SYMTAB]))
        self.assertIn("carries no build id", sc.tie(exe, bare))
        moved = self.file("moved.debug", elf(2, [(".text", 1, 6, b"\x90" * 48)], build_id=b"\1" * 20))
        self.assertIn("allocated sections", sc.tie(exe, moved))
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            self.assertEqual(sc.main(["--tie", exe, other]), 1)
            self.assertEqual(sc.main(["--tie", exe, self.file("x.debug", elf(2, [TEXT, SYMTAB], build_id=b"\1" * 20))]), 0)
            self.assertEqual(sc.main(["--tie", exe, self.file("y.debug", b"this is no ELF" * 4)]), 1)
        self.assertIn("no ELF magic", out.getvalue())

    def test_a_mach_o_by_its_uuid(self):
        exe = self.file("fennec", macho(2, [("__TEXT", ["__text"])], uuid=bytes(range(16))))
        dsym = os.path.join(self.dir.name, "fennec.dSYM")
        self.file("fennec.dSYM/Contents/Resources/DWARF/fennec", macho(10, uuid=bytes(range(16))))
        self.assertIsNone(sc.tie(exe, dsym))
        self.file("other.dSYM/Contents/Resources/DWARF/fennec", macho(10, uuid=bytes(16)))
        self.assertIn("UUIDs are", sc.tie(exe, os.path.join(self.dir.name, "other.dSYM")))
        bare = self.file("bare", macho(2, [("__TEXT", ["__text"])]))
        self.assertIn("carries no LC_UUID", sc.tie(bare, dsym))
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            self.assertEqual(sc.main(["--tie", exe, self.file("not-a-dsym", b"this is no Mach-O")]), 1)
        self.assertIn("no Mach-O magic at 0", out.getvalue())

    def test_a_pe_by_its_pdbs_guid_and_age(self):
        exe = self.file("fennec_server.exe", pe("fennec_server.pdb"))
        self.assertIsNone(sc.tie(exe, self.file("fennec_server.pdb", pdb(bytes(range(16)), 1))))
        self.assertIn("age 1", sc.tie(exe, self.file("x/fennec_server.pdb", pdb(bytes(range(16)), 2))))
        self.assertIn("names PDB 000102", sc.tie(exe, self.file("y/fennec_server.pdb", pdb(bytes(16), 1))))
        self.assertIn("names its PDB fennec_server.pdb, not fennec.pdb",
                      sc.tie(exe, self.file("fennec.pdb", pdb(bytes(range(16)), 1))))
        self.assertIn("0 CodeView records", sc.tie(self.file("bare.exe", pe(None)), self.file("z.pdb", pdb(b"", 1))))
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            self.assertEqual(sc.main(["--tie", exe, self.file("w/fennec_server.pdb", b"junk" * 20)]), 1)
        self.assertIn("no MSF 7.00 superblock", out.getvalue())

    def test_a_pdb_that_lies(self):
        whole = pdb(bytes(range(16)), 1)
        for cut, says in ((whole[:600], "5 blocks of 512 bytes"), (whole[:20], "the MSF superblock")):
            with self.assertRaises(sc.Refused) as e:
                sc.pdb_identity(sc.Blob("x.pdb", cut))
            self.assertIn(says, str(e.exception))
        lying = bytearray(whole)
        struct.pack_into("<I", lying, 512 * 2, 9)  # the directory's block, past the file's five
        with self.assertRaises(sc.Refused) as e:
            sc.pdb_identity(sc.Blob("x.pdb", bytes(lying)))
        self.assertIn("names block 9 of 5", str(e.exception))
        for at, value, says in ((32, 300, "blocks of 300 bytes"),
                                (44, 512 * 129, "whose block list is past one block"),
                                (512 * 3, 1, "no info stream"),
                                (512 * 3 + 8, 4, "an info stream of 4 bytes"),
                                (512 * 3 + 12, 9, "the info stream names block 9 of 5")):
            lying = bytearray(whole)
            struct.pack_into("<I", lying, at, value)
            with self.subTest(says=says), self.assertRaises(sc.Refused) as e:
                sc.pdb_identity(sc.Blob("x.pdb", bytes(lying)))
            self.assertIn(says, str(e.exception))


class Same(Case):
    def test_the_profiles_build_but_for_its_build_id(self):
        a = self.file("a", elf(2, [TEXT], build_id=b"\1" * 20))
        self.assertEqual(sc.same(a, self.file("b", elf(2, [TEXT], build_id=b"\1" * 20))), (None, "byte for byte"))
        self.assertEqual(sc.same(a, self.file("c", elf(2, [TEXT], build_id=b"\2" * 20))),
                         (None, "byte for byte but for the 20 bytes of its build id"))
        why, _ = sc.same(a, self.file("d", elf(2, [(".text", 1, 6, b"\x91" + b"\x90" * 31)], build_id=b"\2" * 20)))
        self.assertIn("differs from", why)
        self.assertIn("beside the build id", why)
        why, _ = sc.same(a, self.file("e", elf(2, [TEXT, DEBUG], build_id=b"\1" * 20)))
        self.assertIn("bytes,", why)
        m = self.file("m", macho(2, uuid=bytes(16)))
        why, _ = sc.same(m, self.file("n", macho(2, uuid=bytes(range(16)))))
        self.assertIn("the first byte at", why)
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            self.assertEqual(sc.main(["--same", a, os.path.join(self.dir.name, "c")]), 0)
            self.assertEqual(sc.main(["--same", a, os.path.join(self.dir.name, "d")]), 1)
        self.assertIn("strip_check: not the same", out.getvalue())

    def test_two_release_builds_build_id_and_all(self):
        a = self.file("a", elf(2, [TEXT], build_id=b"\1" * 20))
        b = self.file("b", elf(2, [TEXT], build_id=b"\1" * 20))
        c = self.file("c", elf(2, [TEXT], build_id=b"\2" * 20))
        self.assertEqual(sc.same(a, b, build_id=True), (None, "byte for byte"))
        why, _ = sc.same(a, c, build_id=True)
        self.assertIn("but for its build id, " + "02" * 20 + " and not " + "01" * 20, why)
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            self.assertEqual(sc.main(["--same", "--build-id", a, b]), 0)
            self.assertEqual(sc.main(["--same", "--build-id", a, c]), 1)
            self.assertEqual(sc.main(["--same", a, c]), 0)
        self.assertIn("strip_check: not the same", out.getvalue())
        with contextlib.redirect_stderr(io.StringIO()):
            self.assertEqual(sc.main(["--same", "--build-id", a]), 2)


class Workflows(unittest.TestCase):
    """Where the check and the symbols run: each place named here, held to
    run them, so that dropping one fails by its name."""

    def jobs(self, name):
        return wc.read((ROOT / ".github" / "workflows" / name).read_text(encoding="utf-8"))["jobs"]

    def runs(self, job):
        return "\n".join(str(s["run"]) for s in wc.steps(job) if "run" in s)

    def sparse(self, job):
        return "\n".join(str(s.get("with", {}).get("sparse-checkout", "")) for s in wc.steps(job))

    def test_each_place_runs_it(self):
        ci, release, packages = self.jobs("ci.yml"), self.jobs("release.yml"), self.jobs("packages.yml")
        swift = self.jobs("swift-binary.yml")
        musl = "target/x86_64-unknown-linux-musl"
        for jobs, job, what in ((ci, "fmt", "python3 tools/test_strip_check.py"),
                                (ci, "build", "tools/symbols.sh"),
                                (ci, "build", f"python3 tools/strip_check.py --same {musl}/cli/fennec "),
                                (ci, "build", f"python3 tools/strip_check.py --same {musl}/release/fennec-server "),
                                (ci, "symbols-macos", "tools/symbols.sh"),
                                (ci, "test", "python3 tools/strip_check.py web/fennec.wasm"),
                                (ci, "linux-ffi", "python3 tools/strip_check.py dist"),
                                (ci, "mobile-android", "python3 tools/strip_check.py dist-mobile"),
                                (ci, "mobile-apple", "python3 tools/strip_check.py integrations/swift/build"),
                                (ci, "flutter-plugin", 'python3 tools/strip_check.py "$RUNNER_TEMP/fennecdb_flutter.tar.gz"'),
                                (ci, "grafana", "tools/image-check.sh fennecdb"),
                                (release, "binaries", "tools/symbols.sh"),
                                (release, "image", "workflow/tools/image-check.sh"),
                                # Each asset a PATH of its own: one holding no binary fails.
                                (release, "sizes", "python3 tools/strip_check.py dist/*.tar.gz dist/*.zip dist/*.aar "
                                                   "dist/*.deb dist/*.rpm"),
                                (packages, "build", "python3 tools/strip_check.py web/fennec.wasm "
                                                    "integrations/cloudflare/fennec.wasm dist-packages"),
                                (packages, "maven", "python3 workflow/tools/strip_check.py"),
                                (packages, "pub", 'python3 workflow/tools/strip_check.py "$RUNNER_TEMP/$pkg.tar.gz"'),
                                (swift, "build", "python3 tools/strip_check.py integrations/swift/build/FennecFFI"
                                                 ".xcframework.zip integrations/swift/build/FennecFFIDynamic")):
            with self.subTest(job=job, what=what):
                self.assertIn(what, self.runs(jobs[job]))
        # The image's binary, a build of its own, is checked by the script
        # both run, with the check beside it in the release's checkout.
        self.assertIn('python3 "$(dirname "$0")/strip_check.py"',
                      (ROOT / "tools" / "image-check.sh").read_text(encoding="utf-8"))
        for jobs, job in ((release, "image"), (packages, "pub"), (packages, "maven"), (release, "sizes")):
            with self.subTest(job=job):
                self.assertIn("tools/strip_check.py", self.sparse(jobs[job]))
        self.assertIn("tools/symbols.sh", (ROOT / "tools" / "windows-zip.sh").read_text(encoding="utf-8"))
        self.assertIn("tools/windows-zip.sh", self.runs(ci["windows-release"]))
        self.assertIn("tools/windows-zip.sh", self.runs(release["windows"]))

    def test_publish_waits_for_the_check_and_lists_the_symbols(self):
        release = self.jobs("release.yml")
        self.assertIn("sizes", release["publish"]["needs"])
        self.assertIn("*.tar.xz", self.runs(release["publish"]))


if __name__ == "__main__":
    unittest.main()
