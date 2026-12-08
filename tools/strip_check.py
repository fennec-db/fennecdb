#!/usr/bin/env python3
"""What ships is stripped: every executable, library and module a release
attaches or a registry is sent, held to the rule of its kind before it goes
out (docs/design/crates.md#stripping-and-debug-info).

    python3 tools/strip_check.py PATH...
    python3 tools/strip_check.py --tie BINARY SYMBOLS
    python3 tools/strip_check.py --same [--build-id] PRESENT SHIPPED

A PATH is a file, or a directory whose files are taken at every depth. An
archive is opened and its members taken -- a tarball (.tar, .tar.gz,
.tar.xz), a zip (the Windows zip, an AAR, an XCFramework's zip), a .deb's
data and an .rpm's payload -- and a static library is walked to its
objects, a fat Mach-O to its slices. Every other file is known by its first
bytes, never by its name: ELF, Mach-O, PE and WebAssembly. A release's
symbols assets (`*-symbols.tar.xz`) are the debug information on purpose
and are passed over, said so. Nothing is passed in silence: an archive
holding no binary says so in a line of its own (`none`), one whose members
this check cannot read -- a .deb's data.tar.zst, a zip's encrypted entry --
is refused, and a PATH that holds no executable, library or module at all
fails, so a caller passing each file that must hold one as a PATH of its
own (release.yml's `sizes`) fails on a file holding none.

The rule of each kind, which is what a release needs of it and no more:

  executable      no debug information, and no symbol table but what the
                  loader reads. ELF: no .debug_*/.zdebug_* section and no
                  .symtab. Mach-O: no __DWARF segment or __debug_* section,
                  no STABS debug map, and no defined symbol but one the
                  dynamic linker reads (REFERENCED_DYNAMICALLY:
                  __mh_execute_header) -- its imports, undefined, are
                  dyld's. PE: no COFF symbol table, no .debug_* section,
                  and no CodeView record naming a directory: a record naming
                  its PDB by the file's name alone is the tie to the PDB a
                  symbols asset holds (the build machine's paths stay out).
  shared library  the same, but its exports are its interface: an ELF
                  keeps .dynsym and no .symtab, a Mach-O dylib its external
                  symbols and no local one, a PE DLL its export table.
  static library  each object keeps its symbol table, which is what a
                  linker links it by, and holds no debug section.
  browser module  no custom section but those `make wasm` leaves (MODULE):
                  no `name`, no `producers`, no `.debug_*`, no source map.

Every length a header gives is held to the file before it is used: a
truncated or lying header is a refusal naming the file and the length,
never a traceback. The formats are read here, in Python, so that one tool
runs on every runner, without readelf, otool or dumpbin.

`--tie BINARY SYMBOLS` holds a shipped binary to the symbols made beside it
(tools/symbols.sh): a Mach-O's LC_UUID to its .dSYM's, slice by slice; a
PE's CodeView GUID and age, and the PDB's name, to the PDB's; an ELF's
build id (.note.gnu.build-id, which every musl binary a release ships
carries) to the one in the file `objcopy --only-keep-debug` wrote, and its
allocated sections -- name, address, size -- to that file's.

`--same PRESENT SHIPPED` holds what ships to the profile's build: byte for
byte, but for an ELF's build id, which the linker hashes from its whole
output, the symbol table the release's build keeps included. With
`--build-id` the build id too: two builds of the release's own, from
checkouts at other paths under other CARGO_HOMEs (CI's build job), are one
file (docs/design/crates.md#reproducible-builds).
"""

import bz2
import gzip
import io
import os
import stat
import struct
import sys
import tarfile
import zipfile
import zlib
import lzma

# The custom sections `make wasm` leaves in the module: none. The profile's
# `strip = true` reaches wasm-ld as --strip-all, which drops `name`,
# `producers`, `target_features` and the debug sections alike
# (crates/fennec-wasm/size_report.py reads the module the same way: as
# served, every custom section dropped, is the shipped build to the byte).
MODULE = frozenset()

# A release's symbols assets, the debug information on purpose.
SYMBOLS_SUFFIX = "-symbols.tar.xz"


class Refused(Exception):
    """A header that does not hold: what the file says and what it is."""


class Blob:
    """Bytes with a name, every read held to their length."""

    def __init__(self, name, data):
        self.name = name
        self.data = data

    def take(self, off, n, what):
        if off < 0 or n < 0 or off + n > len(self.data):
            raise Refused(f"{what} at {off}, {n} bytes, runs past the end ({len(self.data)} bytes)")
        return self.data[off:off + n]

    def unpack(self, fmt, off, what):
        return struct.unpack(fmt, self.take(off, struct.calcsize(fmt), what))

    def cstr(self, off, end, what):
        """The NUL-terminated string at `off`, which must end before `end`."""
        if off < 0 or off >= end or end > len(self.data):
            raise Refused(f"{what} at {off} is outside its table (to {end})")
        stop = self.data.find(b"\0", off, end)
        if stop < 0:
            raise Refused(f"{what} at {off} runs past its table (to {end})")
        return self.data[off:stop].decode("utf-8", "replace")


# --- ELF ---------------------------------------------------------------

ELF_MAGIC = b"\x7fELF"
SHT_NOBITS = 8
SHF_ALLOC = 2
DEBUG_PREFIXES = (".debug", ".zdebug", ".gnu_debugdata", ".stab")


def elf_header(b):
    """`(end, class64, e_type, sections, phdrs)` of the ELF in `b`:
    sections as (name, type, flags, addr, offset, size)."""
    ident = b.take(0, 16, "the ELF identification")
    if ident[:4] != ELF_MAGIC:  # a symbols file --tie was given that is none
        raise Refused("no ELF magic")
    if ident[4] not in (1, 2) or ident[5] not in (1, 2):
        raise Refused(f"ELF class {ident[4]} or byte order {ident[5]} is neither 32/64-bit nor little/big-endian")
    is64 = ident[4] == 2
    end = "<" if ident[5] == 1 else ">"
    if is64:
        (e_type, _, _, _, e_phoff, e_shoff, _, _, e_phentsize, e_phnum, e_shentsize, e_shnum,
         e_shstrndx) = b.unpack(end + "HHIQQQIHHHHHH", 16, "the ELF header")
        shsize, phsize = 64, 56
    else:
        (e_type, _, _, _, e_phoff, e_shoff, _, _, e_phentsize, e_phnum, e_shentsize, e_shnum,
         e_shstrndx) = b.unpack(end + "HHIIIIIHHHHHH", 16, "the ELF header")
        shsize, phsize = 40, 32

    def section(i):
        off = e_shoff + i * shsize
        if is64:
            name, typ, flags, addr, offset, size, link = b.unpack(end + "IIQQQQI", off, f"section header {i}")
        else:
            name, typ, flags, addr, offset, size, link = b.unpack(end + "IIIIIII", off, f"section header {i}")
        return name, typ, flags, addr, offset, size, link

    sections = []
    if e_shoff:
        if e_shentsize != shsize:
            raise Refused(f"section headers of {e_shentsize} bytes, where this class's are {shsize}")
        count, strndx = e_shnum, e_shstrndx
        if count == 0 or strndx == 0xFFFF:  # the extended numbering, in section 0
            _, _, _, _, _, size0, link0 = section(0)
            count = count or size0
            strndx = link0 if strndx == 0xFFFF else strndx
        b.take(e_shoff, count * shsize, f"{count} section headers")
        raw = [section(i) for i in range(count)]
        if count:
            if strndx >= count:
                raise Refused(f"the section names' table is section {strndx} of {count}")
            _, st_type, _, _, st_off, st_size, _ = raw[strndx]
            if st_type == SHT_NOBITS:
                raise Refused("the section names' table holds no bytes in the file")
            b.take(st_off, st_size, "the section names' table")
            for i, (name, typ, flags, addr, offset, size, _) in enumerate(raw):
                label = b.cstr(st_off + name, st_off + st_size, f"section {i}'s name") if i else ""
                if typ != SHT_NOBITS:
                    b.take(offset, size, f"section {label or i}")
                sections.append((label, typ, flags, addr, offset, size))
    phdrs = []
    if e_phoff and e_phnum:
        if e_phentsize != phsize:
            raise Refused(f"program headers of {e_phentsize} bytes, where this class's are {phsize}")
        b.take(e_phoff, e_phnum * phsize, f"{e_phnum} program headers")
        for i in range(e_phnum):
            off = e_phoff + i * phsize
            if is64:
                p_type, _, p_offset, _, _, p_filesz = b.unpack(end + "IIQQQQ", off, f"program header {i}")
            else:
                p_type, p_offset, _, _, p_filesz = b.unpack(end + "IIIII", off, f"program header {i}")
            phdrs.append((p_type, p_offset, p_filesz))
    return end, is64, e_type, sections, phdrs


def elf_is_executable(b, end, is64, e_type, sections, phdrs):
    """An ET_DYN is an executable when it has an interpreter or says it is
    a PIE (DF_1_PIE, which a static PIE has too); a shared library else."""
    if e_type == 2:
        return True
    if any(p_type == 3 for p_type, _, _ in phdrs):  # PT_INTERP
        return True
    for p_type, p_offset, p_filesz in phdrs:
        if p_type != 2:  # PT_DYNAMIC
            continue
        dyn = b.take(p_offset, p_filesz, "the dynamic section")
        fmt, size = (end + "qQ", 16) if is64 else (end + "iI", 8)
        for i in range(0, len(dyn) - size + 1, size):
            tag, val = struct.unpack_from(fmt, dyn, i)
            if tag == 0:
                break
            if tag == 0x6FFFFFFB and val & 0x08000000:  # DT_FLAGS_1, DF_1_PIE
                return True
    return False


def check_elf(b):
    end, is64, e_type, sections, phdrs = elf_header(b)
    found = []
    debug = [(n, s) for n, t, _, _, _, s in sections if n.startswith(DEBUG_PREFIXES)]
    if debug:
        total = sum(s for _, s in debug)
        found.append(f"debug information: {', '.join(n for n, _ in debug[:4])}"
                     f"{' and more' if len(debug) > 4 else ''} ({total} bytes)")
    symtab = [s for n, t, _, _, _, s in sections if t == 2]  # SHT_SYMTAB
    if e_type == 1:
        kind = "ELF object (its .symtab is its interface)"
    elif e_type in (2, 3):
        exe = elf_is_executable(b, end, is64, e_type, sections, phdrs)
        kind = "ELF executable" if exe else "ELF shared library (its .dynsym is its interface)"
        if symtab:
            found.append(f"a symbol table, .symtab ({symtab[0]} bytes), beyond what the loader reads")
    else:
        raise Refused(f"ELF of type {e_type}, neither an object, an executable nor a shared library")
    return kind, found


def elf_alloc(b):
    """The allocated sections, by name, address and size."""
    _, _, _, sections, _ = elf_header(b)
    return [(n, a, s) for n, _, f, a, _, s in sections if f & SHF_ALLOC]


def elf_build_id(b):
    """`(offset, bytes)` of the build id an ELF's notes carry
    (NT_GNU_BUILD_ID), or None."""
    end, _, _, sections, _ = elf_header(b)
    for name, typ, _, _, off, size in sections:
        if typ != 7:  # SHT_NOTE
            continue
        p, stop = off, off + size
        while p + 12 <= stop:
            namesz, descsz, ntype = b.unpack(end + "III", p, f"a note in {name}")
            desc = p + 12 + namesz + (-namesz % 4)
            if desc + descsz > stop:
                raise Refused(f"a note of {namesz} + {descsz} bytes runs past {name}")
            if ntype == 3 and b.data[p + 12:p + 12 + namesz] == b"GNU\0":
                return desc, b.data[desc:desc + descsz]
            p = desc + descsz + (-descsz % 4)
    return None


# --- Mach-O ------------------------------------------------------------

MH_MAGIC = {b"\xfe\xed\xfa\xce": (">", False), b"\xce\xfa\xed\xfe": ("<", False),
            b"\xfe\xed\xfa\xcf": (">", True), b"\xcf\xfa\xed\xfe": ("<", True)}
FAT_MAGIC = {b"\xca\xfe\xba\xbe": False, b"\xca\xfe\xba\xbf": True}
MH_KINDS = {1: "object", 2: "executable", 6: "dylib", 8: "bundle", 10: "dSYM companion"}
CPU = {7: "i386", 0x1000007: "x86_64", 12: "arm", 0x100000C: "arm64", 0x200000C: "arm64_32"}


def macho(b, base=0, size=None):
    """`(filetype, cputype, uuid, sections, symbols)` of the Mach-O at
    `base`: sections as (segment, name, size), a segment's own entry with no
    name; symbols as (n_type, n_desc, name)."""
    size = len(b.data) - base if size is None else size
    magic = b.take(base, 4, "the Mach-O magic")
    if magic not in MH_MAGIC:  # a fat file's slice, or a dSYM --tie was given, that is no Mach-O
        raise Refused(f"no Mach-O magic at {base}")
    end, is64 = MH_MAGIC[magic]
    hdr = 32 if is64 else 28
    cputype, _, filetype, ncmds, sizeofcmds = b.unpack(end + "iIIII", base + 4, "the Mach-O header")
    if hdr + sizeofcmds > size:
        raise Refused(f"load commands of {sizeofcmds} bytes run past the Mach-O's {size}")
    off, stop = base + hdr, base + hdr + sizeofcmds
    uuid, sections, symbols = None, [], []
    for i in range(ncmds):
        cmd, cmdsize = b.unpack(end + "II", off, f"load command {i}")
        if cmdsize < 8 or off + cmdsize > stop:
            raise Refused(f"load command {i} of {cmdsize} bytes runs past the commands' {sizeofcmds}")
        if cmd in (0x1, 0x19):  # LC_SEGMENT, LC_SEGMENT_64
            seg, sect, fmt = (72, 80, end + "16s16sQQ") if cmd == 0x19 else (56, 68, end + "16s16sII")
            nsects = b.unpack(end + "I", off + (64 if cmd == 0x19 else 48), f"load command {i}'s sections")[0]
            if seg + nsects * sect > cmdsize:
                raise Refused(f"segment command {i} names {nsects} sections, past its {cmdsize} bytes")
            segname = b.take(off + 8, 16, "a segment's name").rstrip(b"\0").decode("ascii", "replace")
            sections.append((segname, None, 0))
            for j in range(nsects):
                sname, sseg, _, ssize = b.unpack(fmt, off + seg + j * sect, f"section {j} of load command {i}")
                sections.append((sseg.rstrip(b"\0").decode("ascii", "replace"),
                                 sname.rstrip(b"\0").decode("ascii", "replace"), ssize))
        elif cmd == 0x1B:  # LC_UUID
            if cmdsize < 24:
                raise Refused(f"LC_UUID of {cmdsize} bytes")
            uuid = b.take(off + 8, 16, "LC_UUID").hex()
        elif cmd == 0x2:  # LC_SYMTAB
            symoff, nsyms, stroff, strsize = b.unpack(end + "IIII", off + 8, "LC_SYMTAB")
            entry = 16 if is64 else 12
            if symoff + nsyms * entry > size or stroff + strsize > size:
                raise Refused(f"a symbol table of {nsyms} entries at {symoff}, or its {strsize} bytes of names "
                              f"at {stroff}, runs past the Mach-O's {size}")
            for k in range(nsyms):
                p = base + symoff + k * entry
                strx, n_type, _, n_desc = b.unpack(end + "IBBH", p, f"symbol {k}")
                if strx >= strsize and strx != 0:
                    raise Refused(f"symbol {k}'s name at {strx} is past the names' {strsize} bytes")
                name = b.cstr(base + stroff + strx, base + stroff + strsize, f"symbol {k}'s name") if strsize else ""
                symbols.append((n_type, n_desc, name))
        off += cmdsize
    return filetype, cputype, uuid, sections, symbols


def check_macho(b, base=0, size=None):
    filetype, cputype, _, sections, symbols = macho(b, base, size)
    arch = CPU.get(cputype, f"cpu {cputype}")
    kind = MH_KINDS.get(filetype)
    if kind is None:
        raise Refused(f"Mach-O of file type {filetype}")
    found = []
    debug = [(f"{s},{n}" if n else s, z) for s, n, z in sections
             if s == "__DWARF" or (n or "").startswith(("__debug_", "__apple_"))]
    if debug:
        names = [n for n, _ in debug if "," in n] or [n for n, _ in debug]
        found.append(f"debug information: {', '.join(names[:4])}{' and more' if len(names) > 4 else ''}"
                     f" ({sum(z for _, z in debug)} bytes)")
    # Apple's `strip` leaves one N_OPT entry, `radr://5614542`, in an
    # executable that imports: a marker, no debug map.
    stabs = sum(1 for t, _, n in symbols if t & 0xE0 and (t, n) != (0x3C, "radr://5614542"))
    if stabs and filetype != 1:
        found.append(f"a STABS debug map, {stabs} entries")
    defined = [(t, d, n) for t, d, n in symbols if not t & 0xE0 and t & 0x0E != 0]
    if filetype == 2:
        kept = [n for t, d, n in defined if not d & 0x10]  # REFERENCED_DYNAMICALLY
        if kept:
            found.append(f"{len(kept)} defined symbols the dynamic linker does not read, {', '.join(kept[:3])}"
                         f"{' and more' if len(kept) > 3 else ''}")
        what = "Mach-O executable"
    elif filetype in (6, 8):
        local = [n for t, d, n in defined if not t & 0x01]
        if local:
            found.append(f"{len(local)} local symbols, {', '.join(local[:3])}{' and more' if len(local) > 3 else ''}")
        what = "Mach-O dylib (its external symbols are its interface)"
    elif filetype == 1:
        what = "Mach-O object (its symbol table is its interface)"
    else:
        raise Refused(f"a Mach-O {kind}, which ships in nothing")
    return f"{what}, {arch}", found


def fat_slices(b):
    is64 = FAT_MAGIC[b.take(0, 4, "the fat header")]
    n = b.unpack(">I", 4, "the fat header")[0]
    entry = 32 if is64 else 20
    b.take(8, n * entry, f"{n} fat slices' headers")
    out = []
    for i in range(n):
        if is64:
            cputype, _, offset, size = b.unpack(">iIQQ", 8 + i * entry, f"fat slice {i}")
        else:
            cputype, _, offset, size = b.unpack(">iIII", 8 + i * entry, f"fat slice {i}")
        b.take(offset, size, f"fat slice {i}")
        out.append((CPU.get(cputype, f"cpu {cputype}"), offset, size))
    return out


def is_fat(data):
    # 0xcafebabe is a Java class's magic too, whose version follows: a fat
    # file has few slices, a class a major version of 45 or more.
    return data[:4] in FAT_MAGIC and len(data) >= 8 and struct.unpack(">I", data[4:8])[0] < 20


# --- PE ----------------------------------------------------------------

def pe(b):
    """`(dll, symbols, sections, codeview)`: the COFF symbol table's
    pointer and count, the sections' names, and each CodeView record as
    (guid bytes, age, pdb name)."""
    if b.take(0, 2, "the MZ header") != b"MZ":
        raise Refused("no MZ header")
    lfanew = b.unpack("<I", 0x3C, "the PE header's offset")[0]
    if b.take(lfanew, 4, "the PE signature") != b"PE\0\0":
        raise Refused(f"no PE signature at {lfanew}")
    (_, nsect, _, symptr, nsyms, optsize, chars) = b.unpack("<HHIIIHH", lfanew + 4, "the COFF header")
    opt = lfanew + 24
    magic = b.unpack("<H", opt, "the optional header")[0]
    if magic not in (0x10B, 0x20B):
        raise Refused(f"an optional header of magic {magic:#x}")
    dd = opt + (112 if magic == 0x20B else 96)
    ndirs = b.unpack("<I", dd - 4, "the data directories' count")[0]
    if dd + ndirs * 8 > opt + optsize:
        raise Refused(f"{ndirs} data directories, past the optional header's {optsize} bytes")
    secs = []
    first = opt + optsize
    b.take(first, nsect * 40, f"{nsect} section headers")
    for i in range(nsect):
        name, vsize, vaddr, rawsize, rawptr = b.unpack("<8sIIII", first + i * 40, f"section header {i}")
        secs.append((name.rstrip(b"\0").decode("ascii", "replace"), vsize, vaddr, rawsize, rawptr))

    def at(rva, n, what):
        for name, vsize, vaddr, rawsize, rawptr in secs:
            if vaddr <= rva and rva + n <= vaddr + max(vsize, rawsize):
                off = rawptr + (rva - vaddr)
                if rva + n > vaddr + rawsize:
                    raise Refused(f"{what} at RVA {rva:#x} lies past {name}'s bytes in the file")
                return b.take(off, n, what)
        raise Refused(f"{what} at RVA {rva:#x}, {n} bytes, is in no section")

    codeview = []
    if ndirs > 6:
        rva, size = b.unpack("<II", dd + 6 * 8, "the debug data directory")
        if rva and size:
            raw = at(rva, size, "the debug directory")
            for k in range(size // 28):
                _, _, _, _, typ, dsize, _, dptr = struct.unpack_from("<IIHHIIII", raw, k * 28)
                if typ != 2:  # IMAGE_DEBUG_TYPE_CODEVIEW
                    continue
                rec = b.take(dptr, dsize, "a CodeView record")
                if rec[:4] != b"RSDS" or len(rec) < 25:
                    codeview.append((None, None, f"a CodeView record of form {rec[:4]!r}"))
                    continue
                stop = rec.find(b"\0", 24)
                name = rec[24:stop if stop >= 0 else len(rec)].decode("utf-8", "replace")
                codeview.append((rec[4:20], struct.unpack_from("<I", rec, 20)[0], name))
    return bool(chars & 0x2000), (symptr, nsyms), [s[0] for s in secs], codeview


def check_pe(b):
    dll, (symptr, nsyms), names, codeview = pe(b)
    found = []
    if symptr or nsyms:
        found.append(f"a COFF symbol table, {nsyms} symbols at {symptr}")
    debug = [n for n in names if n.startswith((".debug", "/"))]
    if debug:
        found.append(f"debug sections: {', '.join(debug[:4])}")
    for guid, age, name in codeview:
        if guid is None:
            found.append(name)
        elif "/" in name or "\\" in name or ":" in name:
            found.append(f"a CodeView record naming the build machine's path {name}")
    return ("PE DLL (its export table is its interface)" if dll else "PE executable"), found


# --- WebAssembly -------------------------------------------------------

WASM_MAGIC = b"\0asm"


def leb(b, off, end, what):
    value = shift = 0
    for i in range(5):
        if off + i >= end:
            raise Refused(f"{what}'s length at {off} runs past {end}")
        byte = b.data[off + i]
        value |= (byte & 0x7F) << shift
        shift += 7
        if byte < 0x80:
            return value, off + i + 1
    raise Refused(f"{what}'s length at {off} is longer than five bytes")


def wasm_custom(b):
    if b.take(4, 4, "the module's version") != b"\1\0\0\0":
        raise Refused("a WebAssembly module of another version than 1")
    off, names = 8, []
    while off < len(b.data):
        sid = b.data[off]
        size, body = leb(b, off + 1, len(b.data), f"section {sid}")
        if body + size > len(b.data):
            raise Refused(f"section {sid} at {off}, {size} bytes, runs past the end ({len(b.data)} bytes)")
        if sid == 0:
            n, p = leb(b, body, body + size, "a custom section's name")
            if p + n > body + size:
                raise Refused(f"a custom section's name of {n} bytes runs past its section")
            names.append((b.data[p:p + n].decode("utf-8", "replace"), size))
        off = body + size
    return names


def check_wasm(b):
    extra = [(n, s) for n, s in wasm_custom(b) if n not in MODULE]
    found = [f"custom section `{n}` ({s} bytes)" for n, s in extra]
    return "WebAssembly module", found


# --- archives ----------------------------------------------------------

def ar_members(b):
    """Each member of the ar archive in `b` as (name, offset, size)."""
    off, longnames, out = 8, b"", []
    while off < len(b.data):
        if off + 1 == len(b.data) and b.data[off:off + 1] == b"\n":
            break
        head = b.take(off, 60, "a member's header")
        if head[58:60] != b"`\n":
            raise Refused(f"a member's header at {off} does not end as one")
        name = head[:16].decode("ascii", "replace").rstrip()
        try:
            size = int(head[48:58].decode("ascii").strip() or "0")
        except ValueError:
            raise Refused(f"a member's size at {off} is no number: {head[48:58]!r}")
        data = off + 60
        b.take(data, size, f"member {name}")
        if name.startswith("#1/"):  # BSD: the name follows the header
            try:
                n = int(name[3:])
            except ValueError:
                raise Refused(f"a member's name length {name!r} is no number")
            if n > size:
                raise Refused(f"member {name}'s name of {n} bytes is longer than the member")
            name = b.data[data:data + n].rstrip(b"\0").decode("utf-8", "replace")
            data, size = data + n, size - n
        elif name == "//":
            longnames = b.data[data:data + size]
        elif name.startswith("/") and name[1:].isdigit():
            i = int(name[1:])
            if i >= len(longnames):
                raise Refused(f"member {name} names a long name past the table's {len(longnames)} bytes")
            stop = longnames.find(b"/\n", i)
            name = longnames[i:stop if stop >= 0 else len(longnames)].decode("utf-8", "replace")
        out.append((name.rstrip("/"), data, size))
        off = off + 60 + int(head[48:58].decode("ascii").strip() or "0")
        off += off & 1
    return out


def rpm_payload(b):
    """The cpio archive an .rpm carries, decompressed."""
    off = 96  # the lead
    for which in ("signature", "header"):
        magic = b.take(off, 8, f"the {which} header")
        if magic[:3] != b"\x8e\xad\xe8":
            raise Refused(f"no {which} header at {off}")
        n, size = b.unpack(">II", off + 8, f"the {which} header's counts")
        off += 16 + n * 16 + size
        b.take(0, off, f"the {which} header")
        if which == "signature":
            off += -off % 8
    payload = b.data[off:]
    try:
        if payload[:2] == b"\x1f\x8b":
            return zlib.decompress(payload, 47)
        if payload[:6] == b"\xfd7zXZ\0":
            return lzma.decompress(payload)
    except (zlib.error, lzma.LZMAError) as e:
        raise Refused(f"its payload does not decompress: {e}")
    raise Refused(f"a payload compressed as {payload[:4]!r}, which this check does not read")


def cpio_members(b):
    off, out = 0, []
    while True:
        head = b.take(off, 110, "a cpio header")
        if head[:6] not in (b"070701", b"070702"):
            raise Refused(f"no cpio header at {off}")
        try:
            mode, size, namesize = int(head[14:22], 16), int(head[54:62], 16), int(head[94:102], 16)
        except ValueError:
            raise Refused(f"a cpio header at {off} holds no number")
        name = b.take(off + 110, namesize, "a cpio name").rstrip(b"\0").decode("utf-8", "replace")
        data = off + 110 + namesize
        data += -data % 4
        if name == "TRAILER!!!":
            return out
        b.take(data, size, f"cpio member {name}")
        if mode & 0o170000 == stat.S_IFREG:  # its 32 bits as written: S_ISREG overflows on a lying one
            out.append((name, b.data[data:data + size]))
        off = data + size
        off += -off % 4


def kind_of(data):
    if data[:4] == ELF_MAGIC:
        return "elf"
    if data[:4] in MH_MAGIC:
        return "macho"
    if is_fat(data):
        return "fat"
    if data[:2] == b"MZ":
        return "pe"
    if data[:4] == WASM_MAGIC:
        return "wasm"
    if data[:8] == b"!<arch>\n":
        return "ar"
    return None


def compression(data):
    """The compression `data` is in, by its first bytes, or None."""
    if data[:2] == b"\x1f\x8b":
        return "gzip"
    if data[:6] == b"\xfd7zXZ\0":
        return "xz"
    if data[:3] == b"BZh" and data[4:10] == b"\x31\x41\x59\x26\x53\x59":
        return "bzip2"
    if data[:4] == b"\x28\xb5\x2f\xfd":
        return "zstd"
    return None


DECOMPRESS = {"gzip": gzip.decompress, "xz": lzma.decompress, "bzip2": bz2.decompress}

# What reading an archive the stdlib's way raises on bytes that lie, beside
# its own errors: an encrypted or unknown-method zip entry (RuntimeError,
# NotImplementedError), a negative seek or an undecodable name
# (ValueError), a field past its type (OverflowError, struct.error).
UNREADABLE = (tarfile.TarError, zipfile.BadZipFile, EOFError, zlib.error, lzma.LZMAError, OSError,
              RuntimeError, NotImplementedError, ValueError, OverflowError, struct.error)


def container(name, data, nested=False):
    """The members of an archive, as (name, bytes), or None if it is none.
    One this check cannot read is refused; inside another, a compressed
    file that holds no tarball (a page served as .gz) is a file like any
    other."""
    how = compression(data)
    if how == "zstd":
        raise Refused("compressed as zstd, which this check does not read")
    try:
        if how or data[257:262] == b"ustar":
            raw = DECOMPRESS[how](data) if how else data
            if raw[257:262] != b"ustar":
                if nested:
                    return None
                raise Refused(f"a {how} stream holding no tarball")
            with tarfile.open(fileobj=io.BytesIO(raw), mode="r:") as t:
                return [(m.name, t.extractfile(m).read()) for m in t.getmembers() if m.isfile()]
        if data[:4] == b"PK\3\4":
            with zipfile.ZipFile(io.BytesIO(data)) as z:
                out = []
                for i in z.infolist():
                    mode = i.external_attr >> 16
                    if i.is_dir() or stat.S_ISLNK(mode):
                        continue
                    out.append((i.filename, z.read(i)))
                return out
        if data[:4] == b"\xed\xab\xee\xdb":
            return cpio_members(Blob(name, rpm_payload(Blob(name, data))))
    except UNREADABLE as e:
        raise Refused(f"the archive does not open: {e}")
    return None


def check_blob(b, out, nested=False):
    """Each binary in `b`, checked: lines appended to `out` as (ok, name, text)."""
    k = kind_of(b.data)
    if k is None:
        members = container(b.name, b.data, nested)
        if members is None:
            return 0
        n = 0
        for m, data in members:
            n += check_blob(Blob(f"{b.name}!{m}", data), out, nested=True)
        if not n:
            out.append((None, b.name, f"an archive of {len(members)} files, no executable, library or module"))
        return n
    if k == "ar":
        # A static library's objects, held alike and said once: a library of
        # a thousand objects is one line, with the first object found.
        n, objects, kinds, bad = 0, 0, set(), {}
        for m, o, s in ar_members(b):
            sub = Blob(f"{b.name}!{m}", b.data[o:o + s])
            sk = kind_of(sub.data)
            if m.startswith("data.tar"):  # a .deb's files
                n += check_blob(sub, out, nested=True)
                continue
            if sk is None:  # the symbol index, the long names, a .deb's control
                continue
            if sk not in ("elf", "macho"):
                raise Refused(f"member {m} is a {sk} file, which no static library holds")
            what, found = (check_elf if sk == "elf" else check_macho)(sub)
            objects += 1
            kinds.add(what)
            for f in found:
                first, count = bad.get(f.split(":")[0], (f"{m}: {f}", 0))
                bad[f.split(":")[0]] = (first, count + 1)
        if objects:
            what = f"static library of {objects} objects ({'; '.join(sorted(kinds))})"
            report(out, b.name, what, [f"{count} of its objects hold {head}, the first {first}"
                                       for head, (first, count) in bad.items()])
            n += 1
        elif not n:
            out.append((None, b.name, "an ar archive holding no object, executable, library or module"))
        return n
    if k == "fat":
        n = 0
        for arch, off, size in fat_slices(b):
            sub = Blob(f"{b.name}[{arch}]", b.data[off:off + size])
            # A thin Mach-O, or a static library's (a fat .a): a slice that
            # is the fat file again would never end.
            if kind_of(sub.data) not in ("macho", "ar"):
                raise Refused(f"fat slice {arch} at {off} is neither a thin Mach-O nor a static library")
            n += check_blob(sub, out, nested=True)
        return n
    what, found = {"elf": check_elf, "macho": check_macho, "pe": check_pe, "wasm": check_wasm}[k](b)
    report(out, b.name, what, found)
    return 1


def report(out, name, what, found):
    if found:
        for f in found:
            out.append((False, name, f"{what}: {f}"))
    else:
        out.append((True, name, what))


def files(path):
    if os.path.isdir(path):
        for root, dirs, names in os.walk(path):
            dirs.sort()
            for n in sorted(names):
                full = os.path.join(root, n)
                if not os.path.islink(full):
                    yield full
    else:
        yield path


def check_paths(paths, write=print):
    """0 when every binary under `paths` holds to its kind's rule."""
    bad = 0
    for path in paths:
        if not os.path.exists(path):
            write(f"strip_check: {path}: no such file")
            bad += 1
            continue
        seen = 0
        for f in files(path):
            if f.endswith(SYMBOLS_SUFFIX):
                write(f"skip {f}: a symbols asset, the debug information on purpose")
                seen += 1
                continue
            with open(f, "rb") as fh:
                data = fh.read()
            out = []
            try:
                seen += check_blob(Blob(f, data), out)
            except Refused as e:
                write(f"strip_check: {f}: {e}")
                bad += 1
                seen += 1
                continue
            for ok, name, text in out:
                if ok is None:
                    write(f"none {name}: {text}")
                elif ok:
                    write(f"ok   {name}: {text}")
                else:
                    write(f"strip_check: {name}: {text}")
                    bad += 1
        if not seen:
            write(f"strip_check: {path}: holds no executable, library or module")
            bad += 1
    return bad


# --- the tie between a binary and its symbols ---------------------------

def pdb_identity(b):
    """The GUID and age of the PDB in `b` (its info stream, stream 1)."""
    magic = b"Microsoft C/C++ MSF 7.00\r\n\x1aDS\0\0\0"
    if b.take(0, 32, "the MSF superblock") != magic:
        raise Refused("no MSF 7.00 superblock")
    bsize, _, nblocks, dirbytes, _, mapaddr = b.unpack("<IIIIII", 32, "the MSF superblock")
    if bsize not in (512, 1024, 2048, 4096):
        raise Refused(f"blocks of {bsize} bytes")
    b.take(0, nblocks * bsize, f"{nblocks} blocks of {bsize} bytes")

    def block(i, what):
        if i >= nblocks:
            raise Refused(f"{what} names block {i} of {nblocks}")
        return b.take(i * bsize, bsize, what)

    ndir = -(-dirbytes // bsize)
    if ndir * 4 > bsize:
        raise Refused(f"a directory of {dirbytes} bytes, whose block list is past one block")
    dirblocks = struct.unpack(f"<{ndir}I", block(mapaddr, "the directory's block map")[:ndir * 4])
    directory = b"".join(block(i, "the directory") for i in dirblocks)[:dirbytes]
    d = Blob(b.name, directory)
    nstreams = d.unpack("<I", 0, "the stream count")[0]
    sizes = d.unpack(f"<{nstreams}I", 4, f"{nstreams} streams' sizes")
    if nstreams < 2:
        raise Refused("no info stream")
    off = 4 + 4 * nstreams + 4 * sum(-(-s // bsize) for s in sizes[:1] if s != 0xFFFFFFFF)
    if sizes[1] == 0xFFFFFFFF or sizes[1] < 28:
        raise Refused(f"an info stream of {sizes[1]} bytes")
    first = d.unpack("<I", off, "the info stream's first block")[0]
    info = block(first, "the info stream")
    _, _, age = struct.unpack_from("<III", info, 0)
    return info[12:28], age


def tie(binary, symbols):
    """None when `symbols` is of `binary`, else why it is not."""
    with open(binary, "rb") as f:
        b = Blob(binary, f.read())
    k = kind_of(b.data)
    if k in ("macho", "fat"):
        dwarf = symbols
        if os.path.isdir(symbols):
            d = os.path.join(symbols, "Contents", "Resources", "DWARF")
            names = sorted(os.listdir(d)) if os.path.isdir(d) else []
            if len(names) != 1:
                return f"{symbols} holds {len(names)} files under Contents/Resources/DWARF, not one"
            dwarf = os.path.join(d, names[0])
        with open(dwarf, "rb") as f:
            s = Blob(dwarf, f.read())

        def uuids(x):
            if kind_of(x.data) == "fat":
                return {arch: macho(x, off, size)[2] for arch, off, size in fat_slices(x)}
            _, cpu, uuid, _, _ = macho(x)
            return {CPU.get(cpu, cpu): uuid}
        have, want = uuids(b), uuids(s)
        if None in have.values():
            return f"{binary} carries no LC_UUID"
        if have != want:
            return f"{binary}'s UUIDs are {have}, {dwarf}'s {want}"
        return None
    if k == "pe":
        _, _, _, codeview = pe(b)
        records = [c for c in codeview if c[0] is not None]
        if len(records) != 1:
            return f"{binary} carries {len(records)} CodeView records, not one"
        guid, age, name = records[0]
        if name != os.path.basename(symbols):
            return f"{binary} names its PDB {name}, not {os.path.basename(symbols)}"
        with open(symbols, "rb") as f:
            pguid, page = pdb_identity(Blob(symbols, f.read()))
        if (guid, age) != (pguid, page):
            return f"{binary} names PDB {guid.hex()} age {age}; {symbols} is {pguid.hex()} age {page}"
        return None
    if k == "elf":
        with open(symbols, "rb") as f:
            s = Blob(symbols, f.read())
        have, want = elf_build_id(b), elf_build_id(s)
        if have is None or want is None:
            return f"{binary if have is None else symbols} carries no build id"
        if have[1] != want[1]:
            return f"{binary}'s build id is {have[1].hex()}, {symbols}'s {want[1].hex()}"
        have, want = elf_alloc(b), elf_alloc(s)
        if not have:
            return f"{binary} has no section headers to hold to {symbols}'s"
        if have != want:
            diff = [x for x in have if x not in want][:3] + [x for x in want if x not in have][:3]
            return f"{binary}'s allocated sections are not {symbols}'s: {diff}"
        return None
    return f"{binary} is no ELF, Mach-O or PE file"


def same(present, shipped, build_id=False):
    """`(None, how)` when `shipped` is `present` byte for byte, or but for
    an ELF's build id, which the linker hashes from its whole output,
    symbol table and all, unless `build_id`; `(what differs, None)` else."""
    with open(present, "rb") as f:
        a = Blob(present, f.read())
    with open(shipped, "rb") as f:
        b = Blob(shipped, f.read())
    if a.data == b.data:
        return None, "byte for byte"
    if len(a.data) != len(b.data):
        return f"{shipped} is {len(b.data)} bytes, {present} {len(a.data)}", None
    lo = hi = 0
    if kind_of(a.data) == "elf" and kind_of(b.data) == "elf":
        ia, ib = elf_build_id(a), elf_build_id(b)
        if ia and ib and ia[0] == ib[0] and len(ia[1]) == len(ib[1]):
            lo, hi = ia[0], ia[0] + len(ia[1])
    if a.data[:lo] == b.data[:lo] and a.data[hi:] == b.data[hi:]:
        if build_id:
            # What the stripped bytes do not show: what the strip took out
            # -- the symbol table the release's build kept, a path in it --
            # hashed into the id.
            return (f"{shipped} is {present} but for its build id, {b.data[lo:hi].hex()} and not "
                    f"{a.data[lo:hi].hex()}: what the strip took out differs"), None
        return None, f"byte for byte but for the {hi - lo} bytes of its build id"
    first = next(i for i in range(len(a.data)) if a.data[i] != b.data[i] and not lo <= i < hi)
    return (f"{shipped} differs from {present}{' beside the build id' if hi else ''}, "
            f"the first byte at {first}"), None


def main(argv):
    if argv[:1] == ["--same"]:
        whole = argv[1:2] == ["--build-id"]
        argv = argv[1:] if whole else argv
        if len(argv) != 3:
            print(__doc__.split("\n\n")[1], file=sys.stderr)
            return 2
        try:
            why, how = same(argv[1], argv[2], whole)
        except (Refused, OSError) as e:
            why = f"{argv[1]} or {argv[2]}: {e}"
        if why:
            print(f"strip_check: not the same: {why}")
            return 1
        print(f"ok   {argv[2]} is {argv[1]}, {how}")
        return 0
    if argv[:1] == ["--tie"]:
        if len(argv) != 3:
            print(__doc__.split("\n\n")[1], file=sys.stderr)
            return 2
        try:
            why = tie(argv[1], argv[2])
        except (Refused, OSError) as e:
            why = f"{argv[1]} or {argv[2]}: {e}"
        if why:
            print(f"strip_check: not tied: {why}")
            return 1
        print(f"ok   {argv[1]} is tied to {argv[2]}")
        return 0
    if not argv or any(a.startswith("-") for a in argv):
        print(__doc__.split("\n\n")[1], file=sys.stderr)
        return 2
    return 1 if check_paths(argv) else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
