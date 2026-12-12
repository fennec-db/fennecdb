#!/usr/bin/env python3
"""tools/unsafe_count.py: what it counts and what it does not, which
unsafe code an allow reaches, what an allow's comment says, what a crate's
root must say, and the table held to the sources; then the repository's
own files.

    python3 tools/test_unsafe_count.py
"""

import importlib.util
import os
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
spec = importlib.util.spec_from_file_location("unsafe_count", os.path.join(HERE, "unsafe_count.py"))
uc = importlib.util.module_from_spec(spec)
spec.loader.exec_module(uc)

TOML = "[package]\nname = \"x\"\n"
DENY = "// Says why.\n#![deny(unsafe_code)]\n"


def kinds(src):
    code, _ = uc.lints_check.mask(src)
    return [k for _, k in uc.sites(code)]


def crate(files, counts=None, abi=()):
    """`check` over one crate, `x`, whose files are `files` by their path
    under crates/x/; its row is what the sources hold unless given."""
    tree = {"crates/x/Cargo.toml": TOML}
    tree.update({f"crates/x/{p}": s for p, s in files.items()})
    if counts is None:
        _, totals = uc.check(tree, {}, set(abi))
        counts = {"x": tuple(totals["x"][k] for k in uc.KINDS)}
    return uc.check(tree, counts, set(abi))[0]


class Counted(unittest.TestCase):
    def test_each_kind(self):
        src = (
            "unsafe fn a() {}\npub unsafe extern \"C\" fn b(p: *mut u8) {}\n"
            "pub(crate) const unsafe fn c() {}\nunsafe impl Send for X {}\n"
            "fn d() { unsafe { e() } }\nunsafe extern \"system\" fn f() {}\n"
            "macro_rules! m { ($n:ident) => { pub unsafe extern \"C\" fn $n() {} } }\n"
        )
        self.assertEqual(sorted(kinds(src)), sorted(["fns", "fns", "fns", "impls", "blocks", "fns", "fns"]))

    def test_a_function_pointers_type_is_no_unsafe_code(self):
        src = (
            "type F = unsafe extern \"C\" fn(u64) -> i32;\nfn g(f: unsafe fn(u8)) {}\n"
            "let h: unsafe extern \"system\" fn(i32) = x;\n"
        )
        self.assertEqual(kinds(src), [])

    def test_comments_strings_and_characters_are_not_read(self):
        src = (
            "// unsafe { x }\n/* unsafe impl Send for X {} */\n/// unsafe fn a() {}\n"
            "let s = \"unsafe { }\";\nlet r = r#\"unsafe fn b() {}\"#;\nlet c = '{';\n"
            "fn ok() { unsafe { y() } }\n"
        )
        self.assertEqual(kinds(src), ["blocks"])

    def test_a_kind_with_no_column_is_named(self):
        self.assertEqual(kinds("unsafe trait T {}\n"), [None])
        problems = crate({"src/lib.rs": DENY + "// A trait.\n#[allow(unsafe_code)]\nunsafe trait T {}\n"})
        self.assertTrue(any("no block, fn, impl or export" in p for p in problems), problems)
        # The other two the lint refuses with no `unsafe` written, read once each.
        src = "#[link_section = \".x\"]\nstatic A: u8 = 0;\n#[unsafe(link_section = \".y\")]\nstatic B: u8 = 0;\nglobal_asm!(\"nop\");\n"
        self.assertEqual(kinds(src), [None, None, None])
        self.assertEqual(kinds("#[unsafe(naked)]\nfn f() {}\n"), [None])


class Exports(unittest.TestCase):
    def test_each_spelling_is_one(self):
        src = (
            "#[no_mangle]\npub extern \"C\" fn a() {}\n#[export_name = \"b\"]\npub extern \"C\" fn b() {}\n"
            "#[unsafe(no_mangle)]\npub extern \"C\" fn c() {}\n#[unsafe(export_name = \"d\")]\npub static D: u8 = 0;\n"
            "#[cfg_attr(target_os = \"linux\", no_mangle)]\npub extern \"C\" fn e() {}\n"
            "macro_rules! m { ($n:ident) => { #[ no_mangle ] pub extern \"C\" fn $n() {} } }\n"
        )
        self.assertEqual(kinds(src), ["exports"] * 6)

    def test_an_export_beside_a_link_section_in_one_attribute_is_both(self):
        src = "#[cfg_attr(test, no_mangle, link_section = \".x\")]\npub extern \"C\" fn f() {}\n"
        self.assertEqual(sorted(kinds(src), key=str), [None, "exports"])

    def test_comments_strings_and_other_names_are_not_read(self):
        src = (
            "// #[no_mangle]\n/// #[export_name = \"x\"]\n/* #[unsafe(no_mangle)] */\n"
            "#[doc = \"#[no_mangle]\"]\n#[allow(no_mangle_generic_items)]\nfn f() { let no_mangle = 1; }\n"
        )
        self.assertEqual(kinds(src), [])

    def test_a_file_with_no_unsafe_written_is_read(self):
        files = {"src/lib.rs": DENY, "tests/hook.rs": "#[no_mangle]\npub extern \"C\" fn hook() {}\n"}
        self.assertEqual(crate(files, {"x": (0, 0, 0, 1, 0)}), [])

    def test_a_new_one_changes_an_abi_crates_row(self):
        files = {"src/lib.rs": "// The C ABI.\n#![allow(unsafe_code)]\n#[no_mangle]\npub extern \"C\" fn a() {}\n#[no_mangle]\npub extern \"C\" fn b() {}\n"}
        self.assertEqual(crate(files, {"x": (0, 0, 0, 2, 1)}, abi={"x"}), [])
        self.assertIn("exports 1 -> 2", crate(files, {"x": (0, 0, 0, 1, 1)}, abi={"x"})[0])

    def test_an_allow_reaches_it_from_below_or_above(self):
        below = DENY + "// A hook.\n#[allow(unsafe_code)]\n#[no_mangle]\npub extern \"C\" fn a() {}\n"
        above = DENY + "#[no_mangle]\n// A hook.\n#[allow(unsafe_code)]\npub extern \"C\" fn a() {}\n"
        self.assertEqual(crate({"src/lib.rs": below}), [])
        self.assertEqual(crate({"src/lib.rs": above}), [])
        problems = crate({"src/lib.rs": DENY + "#[no_mangle]\npub extern \"C\" fn a() {}\n"})
        self.assertEqual(len(problems), 1, problems)
        self.assertIn("src/lib.rs:3: unsafe code no `#[allow(unsafe_code)]` reaches", problems[0])

    def test_a_crate_whose_only_unsafe_code_is_exports_denies_it(self):
        src = DENY + "// A hook.\n#[allow(unsafe_code)]\n#[no_mangle]\npub extern \"C\" fn a() {}\n"
        self.assertEqual(crate({"src/lib.rs": src}, {"x": (0, 0, 0, 1, 1)}), [])


class Reached(unittest.TestCase):
    def test_an_allow_on_a_function_reaches_its_body_and_no_further(self):
        src = DENY + (
            "// getrusage: the process's CPU time.\n#[allow(unsafe_code)]\n#[cfg(unix)]\n"
            "fn cpu() -> u64 {\n    if true { unsafe { a() } } else { 0 }\n}\n\n"
            "fn other() {\n    unsafe { b() }\n}\n"
        )
        problems = crate({"src/lib.rs": src})
        self.assertEqual(len(problems), 1, problems)
        self.assertIn("src/lib.rs:11: unsafe code no `#[allow(unsafe_code)]` reaches", problems[0])

    def test_an_allow_on_an_impl_reaches_its_methods(self):
        src = DENY + "// Mapped.\n#[allow(unsafe_code)]\nimpl M {\n    fn a(&self) {\n        unsafe { x() }\n    }\n}\n"
        self.assertEqual(crate({"src/lib.rs": src}), [])

    def test_an_allow_on_an_unsafe_impl_reaches_it(self):
        src = DENY + "// Sent.\n// SAFETY: plain data.\n#[allow(unsafe_code)]\nunsafe impl Send for X {}\n"
        self.assertEqual(crate({"src/lib.rs": src}), [])

    def test_an_allow_on_an_inline_module_reaches_it_and_not_past(self):
        src = DENY + (
            "// The calls.\n#[allow(unsafe_code)]\nmod sys {\n    pub fn a() { unsafe { x() } }\n}\n"
            "mod other {\n    pub fn b() { unsafe { y() } }\n}\n"
        )
        problems = crate({"src/lib.rs": src})
        self.assertEqual([p.split(":")[1] for p in problems], ["9"])

    def test_a_files_own_allow_reaches_all_of_it(self):
        files = {
            "src/lib.rs": DENY + "mod fs;\n",
            "src/fs.rs": "//! The file.\n\n// The mapped file.\n#![allow(unsafe_code)]\n\nfn a() { unsafe { x() } }\nunsafe fn b() {}\n",
        }
        self.assertEqual(crate(files), [])

    def test_an_inner_allow_in_a_block_reaches_that_block(self):
        src = DENY + "mod a {\n    // Calls.\n    #![allow(unsafe_code)]\n    fn f() { unsafe { x() } }\n}\nfn g() { unsafe { y() } }\n"
        problems = crate({"src/lib.rs": src})
        self.assertEqual([p.split(":")[1] for p in problems], ["8"])

    def test_an_allow_on_a_statement_reaches_it(self):
        src = DENY + "fn f() {\n    // One read.\n    #[allow(unsafe_code)]\n    let v = unsafe { x() };\n}\n"
        self.assertEqual(crate({"src/lib.rs": src}), [])

    def test_a_module_declared_by_name_is_allowed_in_its_file(self):
        files = {"src/lib.rs": DENY + "// The file.\n#[allow(unsafe_code)]\nmod fs;\n", "src/fs.rs": "fn a() { unsafe { x() } }\n"}
        problems = crate(files)
        self.assertTrue(any("declared by name" in p for p in problems), problems)
        self.assertTrue(any(p.startswith("crates/x/src/fs.rs:1: unsafe code") for p in problems), problems)

    def test_a_cfg_no_build_here_compiles_is_read_too(self):
        src = DENY + "#[cfg(target_os = \"android\")]\nfn f() { unsafe { x() } }\n"
        self.assertEqual(len(crate({"src/lib.rs": src})), 1)

    def test_tests_and_examples_are_counted_not_held_to_an_allow(self):
        files = {
            "src/lib.rs": DENY,
            "tests/all.rs": "fn t() { unsafe { x() } }\n",
            "examples/e.rs": "unsafe impl Send for X {}\n",
        }
        self.assertEqual(crate(files, {"x": (1, 0, 1, 0, 0)}), [])

    def test_a_file_a_library_takes_by_path_is_held(self):
        files = {
            "src/lib.rs": DENY + "#[cfg(test)]\n#[path = \"../tests/held.rs\"]\nmod held;\n",
            "tests/held.rs": "fn t() { unsafe { x() } }\n",
        }
        problems = crate(files)
        self.assertEqual(len(problems), 1, problems)
        self.assertTrue(problems[0].startswith("crates/x/tests/held.rs:1:"), problems)

    def test_an_abi_crates_root_reaches_all_of_it(self):
        files = {"src/lib.rs": "// The C ABI.\n#![allow(unsafe_code)]\nmod jni;\n", "src/jni.rs": "fn f() { unsafe { x() } }\n"}
        self.assertEqual(crate(files, abi={"x"}), [])
        self.assertTrue(any("root takes `#![deny(unsafe_code)]`" in p for p in crate(files)))


class Said(unittest.TestCase):
    def test_an_allow_says_what_for(self):
        src = DENY + "#[allow(unsafe_code)]\nfn f() { unsafe { x() } }\n"
        self.assertEqual(len(crate({"src/lib.rs": src})), 1)
        self.assertIn("has no `//` comment", crate({"src/lib.rs": src})[0])

    def test_a_doc_comment_is_not_the_saying(self):
        src = DENY + "/// Docs.\n#[allow(unsafe_code)]\nfn f() { unsafe { x() } }\n"
        self.assertIn("has no `//` comment", crate({"src/lib.rs": src})[0])

    def test_a_comment_after_it_on_its_line_says_it(self):
        src = DENY + "#[allow(unsafe_code)] // getrandom.\nfn f() { unsafe { x() } }\n"
        self.assertEqual(crate({"src/lib.rs": src}), [])
        self.assertEqual([c for _, _, c, _ in uc.allows(src)], ["getrandom."])

    def test_a_safety_paragraph_is_not_the_saying(self):
        # times.rs's `unsafe impl`s: clippy reads SAFETY right above the
        # attributes, so what the code is for goes above it.
        src = DENY + (
            "// The mapped pages, sent to another thread.\n// SAFETY: read-only, and\n"
            "// unmapped once.\n#[allow(unsafe_code)]\nunsafe impl Send for Map {}\n"
        )
        self.assertEqual(crate({"src/lib.rs": src}), [])
        self.assertEqual([c for _, _, c, _ in uc.allows(src)], ["The mapped pages, sent to another thread."])
        after = DENY + "// safety: read-only.\n//\n// The pages, sent.\n#[allow(unsafe_code)]\nunsafe impl Send for Map {}\n"
        self.assertEqual([c for _, _, c, _ in uc.allows(after)], ["The pages, sent."])

    def test_a_safety_comment_alone_says_nothing(self):
        for said in ("// SAFETY: plain data,\n// read-only.\n#[allow(unsafe_code)]", "#[allow(unsafe_code)] // SAFETY: plain data."):
            problems = crate({"src/lib.rs": DENY + said + "\nunsafe impl Send for X {}\n"})
            self.assertEqual(len(problems), 1, problems)
            self.assertIn("has no `//` comment", problems[0])
        self.assertIn("only a SAFETY one", crate({"src/lib.rs": DENY + "// SAFETY: plain.\n#[allow(unsafe_code)]\nunsafe impl Send for X {}\n"})[0])

    def test_a_saying_of_several_lines_is_read_whole(self):
        src = DENY + "/// Docs.\n// A wipe: volatile stores, which the\n// optimizer keeps.\n#[allow(unsafe_code)]\nfn f() { unsafe { x() } }\n"
        self.assertEqual([c for _, _, c, _ in uc.allows(src)], ["A wipe: volatile stores, which the optimizer keeps."])

    def test_an_allow_among_other_lints_is_one(self):
        src = DENY + "// Calls.\n#[allow(dead_code, unsafe_code)]\nfn f() { unsafe { x() } }\n"
        self.assertEqual(crate({"src/lib.rs": src}), [])


class Roots(unittest.TestCase):
    def test_every_root_denies(self):
        held = DENY + "// Calls.\n#[allow(unsafe_code)]\nfn f() { unsafe { x() } }\n"
        files = {
            "src/lib.rs": "fn a() {}\n", "src/main.rs": held, "src/bin/b.rs": "fn main() {}\n",
            "src/bin/c/main.rs": "mod d;\nfn main() {}\n", "src/bin/c/d.rs": "fn e() {}\n",
        }
        problems = crate(files)
        self.assertEqual(
            sorted(p.split(":")[0] for p in problems),
            ["crates/x/src/bin/b.rs", "crates/x/src/bin/c/main.rs", "crates/x/src/lib.rs"],
        )

    def test_a_root_wide_allow_is_refused_beside_a_deny(self):
        src = DENY + "// All of it.\n#![allow(unsafe_code)]\nfn a() { unsafe { x() } }\n"
        self.assertTrue(any("no root-wide allow" in p for p in crate({"src/lib.rs": src})))

    def test_a_deny_inside_a_module_is_not_the_roots(self):
        src = "mod a {\n    #![deny(unsafe_code)]\n}\n"
        self.assertTrue(any("root takes" in p for p in crate({"src/lib.rs": src})))

    def test_a_crate_with_none_forbids(self):
        self.assertTrue(any("forbid" in p for p in crate({"src/lib.rs": DENY}, {"x": (0, 0, 0, 0, 0)})))
        forbid = "// None.\n#![forbid(unsafe_code)]\n"
        self.assertEqual(crate({"src/lib.rs": forbid}, {"x": (0, 0, 0, 0, 0)}), [])


class Table(unittest.TestCase):
    def test_a_new_one_changes_the_row(self):
        src = DENY + "// Calls.\n#[allow(unsafe_code)]\nfn f() { unsafe { x() }; unsafe { y() } }\n"
        problems = crate({"src/lib.rs": src}, {"x": (1, 0, 0, 0, 1)})
        self.assertEqual(problems, ["tools/unsafe_count.py: x's row is (1, 0, 0, 0, 1), its sources hold (2, 0, 0, 0, 1) (blocks 1 -> 2)"])

    def test_a_new_allow_changes_the_row(self):
        src = DENY + "// Calls.\n#[allow(unsafe_code)]\nfn f() { unsafe { x() } }\n// More.\n#[allow(unsafe_code)]\nfn g() {}\n"
        self.assertIn("allows 1 -> 2", crate({"src/lib.rs": src}, {"x": (1, 0, 0, 0, 1)})[0])

    def test_a_row_has_a_column_for_each_kind(self):
        tree = {"crates/x/Cargo.toml": TOML, "crates/x/src/lib.rs": "// None.\n#![forbid(unsafe_code)]\n"}
        self.assertIn("x's row has 4 columns", uc.check(tree, {"x": (0, 0, 0, 0)}, set())[0][0])

    def test_a_crate_needs_its_row_and_a_row_its_crate(self):
        tree = {"crates/x/Cargo.toml": TOML, "crates/x/src/lib.rs": DENY}
        self.assertIn("COUNTS has no row for x", uc.check(tree, {}, set())[0][0])
        problems = uc.check(tree, {"x": (0, 0, 0, 0, 0), "gone": (0, 0, 0, 0, 0)}, set())[0]
        self.assertIn("COUNTS has a row for gone, which is no crate", problems[-1])


class TheRepository(unittest.TestCase):
    def test_its_crates_are_as_the_table_has_them(self):
        self.assertEqual(uc.main([]), 0)


if __name__ == "__main__":
    unittest.main()
