#!/bin/sh
# `make miri`, CI's miri job (docs/design/conventions.md#miri): the tests
# Miri can run of the crates' `unsafe` code, interpreted on the Makefile's
# dated nightly. Miri is an interpreter: it reads each pointer's use against
# what the pointer was made from and the references beside it, each read
# against what was written, each thread's place against the others', where
# AddressSanitizer watches a compiled program's blocks -- and it needs no
# CPU of its target, so the two legs below run on any host:
#
#   x86_64-unknown-linux-gnu    fennec-core's CRC instruction, lanes, arenas
#                               and a stream's lists, what fennec-abi reads
#                               of a caller's buffers, the buffers a page
#                               hands fennec-wasm's exports and an app
#                               fennec-ffi's C ABI, fennec-http's wipe
#                               and fennec-archive's seal
#   aarch64-unknown-linux-gnu   fennec-core's own again, where aarch64 writes
#                               its own: the CRC instruction, the lanes, the
#                               NEON kernels
#
#   NIGHTLY=nightly-YYYY-MM-DD sh tools/miri.sh    (make miri hands it FUZZ_NIGHTLY)
#
# A report -- undefined behaviour, a data race, a leak -- ends the run,
# failed. What it leaves out is named here, each with its reason: Miri runs
# no call out of Rust but the few it models, no assembly and not every
# intrinsic, and it runs a test some hundreds of times slower than the CPU
# does, so a sweep is left to the test job and a quick test of the same code
# stands in. A name below that no test bears any more fails the run before
# any test of its crate is interpreted: a renamed test is never left out
# in silence.
set -eu
# (No apostrophe in the message: a Mac's `sh` reads one inside `${...}` as
# a quote's start.)
: "${NIGHTLY:?the dated nightly, FUZZ_NIGHTLY of the Makefile: run make miri}"
CARGO=${CARGO:-cargo}
X86=x86_64-unknown-linux-gnu
ARM=aarch64-unknown-linux-gnu

# A list's names, one a line; the lines from `#` are their reasons.
names() { sed -e 's/[[:space:]]*#.*//' -e '/^[[:space:]]*$/d'; }
skips() { for name in $1; do printf ' --skip %s' "$name"; done; }

# Miri's floats are the host's (`-Zmiri-deterministic-floats`): left alone
# it adds an error in the last place to what Rust leaves unspecified --
# `powi`, the transcendental functions -- and the tests hold our numbers to
# the standard library's bit for bit (`codec::tests::half_precision_roundtrip`
# takes 2^-24 from `powi`). It says nothing of memory.
FLAGS=-Zmiri-deterministic-floats
# fennec-ffi's tests alone see the machine's clock: the native library asks
# the time a schema is compared at, which Miri's isolation refuses a
# program. The others run isolated: no file, no clock, no variable of the
# machine's.
FFI_FLAGS="$FLAGS -Zmiri-disable-isolation"

# fennec-core's tests of the `unsafe` code each target writes for itself.
kernels() { names <<'END'
# The CRC's instruction (`crc::raw`), which the build is told the CPU has
# (`-Ctarget-feature`): Miri's CPU has no feature a build did not name, so
# detection at run time finds none and the table would answer.
crc::
# The lanes over a vector's top bits (`value::held`, `held_copy`).
value::tests::held_takes_the_numbers_a_field_holds
value::tests::a_block_is
value::tests::a_whole_vector_is_the_quick_read
value::tests::a_list_compared_with_a_vector
# The distance kernels against the scalar strips: the f32, f16 and
# four-at-a-time ones at a strip and its tail, the int8 and bit codes'.
at_a_strip_and_its_tail
vector::tests::the_code_kernels_are_dot_over_widened_codes
vector::tests::planes_sum_the_parts_under_the_signs
vector::tests::fast_half_matches_exact
END
}
KERNELS=$(kernels)

# fennec-core's tests that are every target's alike, run once: the codec,
# the JSON writer and the number writer it calls (`from_utf8_unchecked` over
# digits), and a graph restored into its arena, a share at a time, and
# walked (`set_len` over what the shares wrote).
plain() { names <<'END'
codec::
json::
vector::tests::a_graph_record
vector::tests::a_count_of_nodes_past_the_record
vector::tests::a_copy_joins_its_node
vector::tests::a_node_among_tombstones
vector::tests::the_halves_a_record_carries
vector::tests::delete_and_filter
END
}
PLAIN=$(plain)

# The sweeps left to the test job, which runs them compiled: each takes an
# interpreter from most of a minute to ten on an M-series Mac (seconds
# beside each, `>` where it was stopped there), and Miri reads the same
# code in the quick tests named above. Skipped by name where a filter above
# would pick one, and named beside those all the same, so that the reason is
# written once. aarch64's `four_at_a_time_is_one_at_a_time` (>240) and
# `int8_kernels_match_the_scalar_strips` (>240) are left out as the f32 and
# f16 sweep is, the first with its quick test, the second with
# `the_code_kernels_are_dot_over_widened_codes`. A sweep whose size is a
# count takes fewer of its cases under `cfg!(miri)` in the test itself, and
# is not named here (two of `json::`'s).
slow() { names <<'END'
# 245 KiB a bit at a time, by table and by instruction: 290, and 210 for
# aarch64. Its lanes are safe code; the `unsafe` is the call, which
# `the_published_values` makes.
crc::tests::every_way_gives_the_same_bits
# Every length to 70 and three long ones, 30 rounds: >240. The same body
# runs once over a strip and its tail (`..._at_a_strip_and_its_tail`).
vector::tests::f32_and_f16_kernels_match_the_scalar_strips
# Every place of 79 lengths under 30 numbers: >600. `a_block_is_held_...`
# and `a_block_is_copied_...` hand the lanes a few of them.
value::tests::held_and_its_copy_answer_as_each_component_does
codec::tests::a_value_nests_no_deeper_than_json_may_be_written   # >100
json::tests::a_vector_read_in_one_pass_is_the_one_read_a_value_at_a_time   # >100
json::tests::a_whole_float_reads_back_as_itself                  # >100
json::tests::escaping_a_word_at_a_time_escapes_every_byte        # >100
json::tests::f32s_read_back_through_an_f64                       # >100
# Seven texts cut at every character, each half through 13 readers: about
# 900 s of CI's runner (`json::` picked it up on 12 December, the job's
# 7 minutes became 21 to past its bound of 30). Its readers are safe code,
# whose sums it holds; the other `json::` tests read the same code.
json::tests::a_text_cut_anywhere_is_read_or_refused_by_every_reader
# A list of 100 000 strings, about 8 ms a string of CI's runner: read once
# in a quick test it took 818 s, and the job passed its bound of 30. Safe
# code; `a_budget_of_values_reads_its_count_and_refuses_the_next` reads the
# same at a budget of 130.
json::tests::a_long_list_reads_its_budget_and_is_refused_at_the_next
END
}
SLOW=$(slow)

# What Miri's aarch64 has no model of: `vst1q_u8_x4`, the store `held_copy`
# copies a block with (`llvm.aarch64.neon.st1x4`). `held`'s lanes run.
arm_lacks() { names <<'END'
value::tests::a_block_is_copied_through_the_lanes_as_its_components_answer
END
}
ARM_LACKS=$(arm_lacks)

# fennec-abi's reading of a caller's buffers: the vectors beside the JSON
# and the lists of numbers taken from them.
abi() { names <<'END'
tests::vectors_beside_the_json
tests::a_vector
tests::a_list_of_numbers
END
}
ABI=$(abi)

# fennec-archive's seal (`seal.rs`, fennec-http's lib until the archive's
# crate): a file's frames dropped in place and their key's field read back
# where the drop left it, and a key read from hex or generated wiping the
# bytes it was made of. Named, each, so that a run finding none fails:
# `wipe` alone, which picked them in fennec-http's lib, matches crypto's
# own tests there, and found nothing missing when they moved.
seal() { names <<'END'
seal::tests::frames_wipe_their_key_as_they_drop
seal::tests::a_key_read_from_hex_wipes_the_bytes_it_read
seal::tests::a_generated_key_wipes_the_random_bytes_it_was_made_of
END
}
SEAL=$(seal)

# fennec-ffi's test of `fennec_open` over a file, the one function of the C
# ABI whose test opens one: the open locks it (`fcntl`'s `F_SETLK`) and maps
# it, and Miri models neither. Every other function's is called at its edges.
ffi_files() { names <<'END'
bounds::an_open_reads_its_path_to_its_length
END
}
FFI_FILES=$(ffi_files)

# What stands in for it: `fennec_open`'s refusals, which read its path and
# write its answer and open nothing. `bounds::` picks this test already; it
# is named so that a run with no test of that name fails, and `fennec_open`
# never goes uninterpreted in silence. The one site of its three left out is
# the write of the handle, which follows an open.
ffi_open() { names <<'END'
bounds::an_open_is_refused_before_it_touches_a_file
END
}
FFI_OPEN=$(ffi_open)

# miri <target> <target feature> <Miri's flags> <cargo's arguments> -- <filters and skips>
miri() {
    target=$1 feature=$2 flags=$3
    shift 3
    build=
    while [ "$1" != -- ]; do
        build="$build $1"
        shift
    done
    shift
    echo "tools/miri.sh: $target,$build"
    list=$(RUSTFLAGS="-Ctarget-feature=$feature" MIRIFLAGS="$flags" \
        "$CARGO" "+$NIGHTLY" miri test --target "$target" $build -- --list)
    for name in "$@"; do
        [ "$name" = --skip ] && continue
        printf '%s\n' "$list" | grep -q -F -- "$name" || {
            echo "tools/miri.sh: no test of$build is named $name: a test renamed or gone, to be named here again or let go of" >&2
            exit 1
        }
    done
    RUSTFLAGS="-Ctarget-feature=$feature" MIRIFLAGS="$flags" \
        "$CARGO" "+$NIGHTLY" miri test --target "$target" $build -- "$@"
}

miri $X86 +sse4.2 "$FLAGS" -p fennec-core --lib -- $KERNELS $PLAIN $(skips "$SLOW")
# A stream's lists, dropped by hand (`engine::Lists`).
miri $X86 +sse4.2 "$FLAGS" -p fennec-core --test all -- changes::held_lists
miri $X86 +sse4.2 "$FLAGS" -p fennec-abi --lib -- $ABI
# fennec-http's wipe (`crypto::wipe`): its volatile stores and its view of a
# run as `u64`s at every offset and length, and each holder's drop read back
# by `tests/wipe.rs`'s own allocator. The rest of the crate asks the kernel.
miri $X86 +sse4.2 "$FLAGS" -p fennec-http --lib --test wipe -- wipe
miri $X86 +sse4.2 "$FLAGS" -p fennec-archive --lib -- $SEAL
# With a Durable Object's module (`object.rs`), whose tests are beside the rest.
miri $X86 +sse4.2 "$FLAGS" -p fennec-wasm --features object --lib --
miri $X86 +sse4.2 "$FFI_FLAGS" -p fennec-ffi --lib --test all -- tests:: bounds:: $FFI_OPEN $(skips "$FFI_FILES")
miri $ARM +crc "$FLAGS" -p fennec-core --lib -- $KERNELS $(skips "$SLOW") $(skips "$ARM_LACKS")
