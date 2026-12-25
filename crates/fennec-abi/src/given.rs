//! What a binary is given as it starts -- its arguments, the values after
//! its flags, its variables -- read one way by the three: `fennec-server`,
//! `fennec-shard` and the shell. Here beside [`crate::lock`], for which each
//! links this crate in every build, the smallest shell's too. Not compiled
//! into the browser module, which is given nothing so.
//!
//! What each took in silence and read as something else is refused: a
//! variable set to what is not text, read as one not set (a token of raw
//! bytes, and the server asked for none); a flag standing where a value was
//! left out (`--http-token $TOKEN --http-read-only` with TOKEN unset: a token
//! of that name, and a server that takes writes); a second of a flag that
//! holds one thing, the first dropped. Every refusal is the text its binary
//! says and exits 2 with, before a database is opened or made
//! (docs/design/conventions.md#what-a-binary-is-given).

use std::env::VarError;
use std::time::Duration;

/// The arguments after the binary's own name. One that is not text -- a
/// file's name in another encoding -- is refused, where `std::env::args`
/// ends the process in a panic.
pub fn arguments() -> Result<Vec<String>, String> {
    std::env::args_os()
        .skip(1)
        .map(|a| {
            a.into_string().map_err(|a| {
                format!(
                    "an argument is not text (UTF-8): {a:?}. Where it names a file, rename the \
                     file, or give a link whose name is text"
                )
            })
        })
        .collect()
}

/// The value of `flag`, `args[i]`: refused where there is none, and where it
/// is a flag of `whose` own (`own`) -- a variable given it unset and
/// unquoted, which handed `flag` the flag after it. Only a word that is one
/// of them whole: a token, a file or a statement may begin with a dash.
pub fn value(
    args: &[String],
    i: usize,
    flag: &str,
    whose: &str,
    own: impl Fn(&str) -> bool,
) -> Result<String, String> {
    match args.get(i) {
        None => Err(format!("{flag} expects a value")),
        Some(v) if own(v) => Err(format!(
            "{flag} was given `{v}`, a flag of {whose} -- a variable given it unset? Give it a \
             value, or leave the flag out"
        )),
        Some(v) => Ok(v.clone()),
    }
}

/// Whether `word` is a flag `usage` lists, for [`value`]: one that begins an
/// option's line, `-f` and `--file` of `  -f, --file <path>  ...`. A help
/// names other commands' flags in its text, which are none of this one's,
/// and `tests/api_golden.rs` holds the flags it lists to its parser's.
pub fn lists(usage: &str, word: &str) -> bool {
    let named = word.trim_start_matches('-');
    if named == word || !named.starts_with(|c: char| c.is_ascii_alphabetic()) {
        return false;
    }
    let of_the_line = |line: &str| {
        // A line that goes on with an option's text stands further in.
        let option = line.trim_start();
        line.len() - option.len() < 8
            && option
                .split_whitespace()
                .take_while(|w| w.starts_with(['-', '<']))
                .any(|w| w.trim_end_matches(',') == word)
    };
    matches!(word, "-h" | "--help") || usage.lines().any(of_the_line)
}

/// Why the flag `args[i]` is refused a second time, where it is one of
/// `holds`, the flags that hold one thing, each with what to do instead. The
/// later of any other stands for the one before, which a deployment's own
/// flags after the kit's rest on. No value before it is taken for the flag:
/// one that is a flag was refused ([`value`]).
pub fn again(args: &[String], i: usize, holds: &[(&str, &str)]) -> Option<String> {
    let (flag, why) = holds.iter().find(|(flag, _)| args[i] == *flag)?;
    args[..i]
        .contains(&args[i])
        .then(|| format!("{flag} a second time: {why}"))
}

/// What makes a token: said where one is refused.
const MAKE: &str = "make one with `openssl rand -hex 32`";

/// The variable `name`: `None` where it is not set, its text where it is,
/// empty where it was left so. Set to what is not text it is refused, its
/// value not said, where `env::var(..).ok()` reads it as one not set.
pub fn variable(name: &str) -> Result<Option<String>, String> {
    named(name, "give it as text, or unset it")
}

/// [`variable`], for a secret: set and empty is unset, as a deployment's
/// environment file leaves a line it does not use.
pub fn secret(name: &str) -> Result<Option<String>, String> {
    Ok(named(name, MAKE)?.filter(|v| !v.is_empty()))
}

/// [`secret`], for a token requests carry to this process ([`carried`]).
pub fn token(name: &str) -> Result<Option<String>, String> {
    let token = secret(name)?;
    if let Some(t) = &token {
        carried(name, t)?;
    }
    Ok(token)
}

fn named(name: &str, instead: &str) -> Result<Option<String>, String> {
    match std::env::var(name) {
        Ok(v) => Ok(Some(v)),
        Err(VarError::NotPresent) => Ok(None),
        Err(VarError::NotUnicode(_)) => {
            Err(format!("{name} is set and is not text (UTF-8): {instead}"))
        }
    }
}

/// Refuses a token, `name`'s, that no request can carry to the process
/// holding it: the white space after an `Authorization` line's value is
/// none of it, and a control character in one is answered 400
/// (`fennec_http::http::read_head`). A secret made with `echo`, its line's
/// end taken with it, had a server answer every request 401, the right
/// token's too.
pub fn carried(name: &str, token: &str) -> Result<(), String> {
    let why = if token.ends_with(|c: char| c.is_ascii_whitespace()) {
        "ends in white space, which no request can send: take it off, or"
    } else if token.bytes().any(|b| b.is_ascii_control() && b != b'\t') {
        "holds a control character, which no request can send:"
    } else {
        return Ok(());
    };
    Err(format!("{name} {why} {MAKE}"))
}

/// What `read` makes of the variables it asks its argument for, refused
/// where one of them is set and is not text ([`variable`]): for a reader of
/// several -- a store's keys and address, a collector's -- that takes a
/// function answering `None` for one not set.
pub fn reading<T>(read: impl FnOnce(&dyn Fn(&str) -> Option<String>) -> T) -> Result<T, String> {
    let refused = std::cell::RefCell::new(None);
    let read = read(&|name| {
        variable(name).unwrap_or_else(|why| {
            refused.borrow_mut().get_or_insert(why);
            None
        })
    });
    match refused.into_inner() {
        Some(why) => Err(why),
        None => Ok(read),
    }
}

/// `v` MiB in bytes, as `flag` was given it: as written, or refused naming
/// the most a size holds. Shifted into its place unasked,
/// `--max-memory 17592186044417` was a ceiling of 1 MiB.
pub fn mib(flag: &str, v: &str) -> Result<usize, String> {
    const MOST: usize = usize::MAX >> 20;
    match v.parse::<usize>() {
        Ok(n) if n <= MOST => Ok(n << 20),
        _ => Err(format!("{flag} expects MiB, {MOST} at most, got `{v}`")),
    }
}

/// `v` seconds, as `flag` was given them: one at least, and at most those
/// whose milliseconds an `i64` holds, as a time is kept and a lease sent.
pub fn seconds(flag: &str, v: &str) -> Result<Duration, String> {
    const MOST: u64 = i64::MAX as u64 / 1000;
    match v.parse::<u64>() {
        Ok(n) if (1..=MOST).contains(&n) => Ok(Duration::from_secs(n)),
        _ => Err(format!("{flag} expects seconds, 1 to {MOST}, got `{v}`")),
    }
}

/// `v` as `flag` was given it, a duration like `like`: `90s`, `30m`, `6h`,
/// `7d`, an archive's, `fennec-server`'s and the shell's alike.
pub fn duration(flag: &str, like: &str, v: &str) -> Result<Duration, String> {
    // 36 500 days at most: past it `Instant::now() + d` overflows -- a panic
    // a supervisor restarts into -- long before `u64` seconds do.
    const DAYS: u64 = 36_500;
    let read = || {
        let (at, unit) = v.char_indices().next_back()?;
        let secs = match unit {
            's' => 1,
            'm' => 60,
            'h' => 3600,
            'd' => 86_400,
            _ => return None,
        };
        let n: u64 = v[..at].parse().ok()?;
        n.checked_mul(secs)
    };
    match read() {
        Some(secs) if (1..=DAYS * 86_400).contains(&secs) => Ok(Duration::from_secs(secs)),
        _ => Err(format!(
            "{flag} expects a duration like {like}, {DAYS}d at most, got `{v}`"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const USAGE: &str = "\
usage: tool --also <not an option's line> [options]

  -f, --file <path>         a file, as `other --keep` makes one
      --slot <name>, --publication <name>
                            two of a line, the text in their own
      --read-only           take no lock; --write is another's
                            --elsewhere says what a line goes on with

A flag given twice takes its last value
-- as prose may say at a line's start.
";

    fn args(line: &str) -> Vec<String> {
        line.split(' ').map(String::from).collect()
    }

    #[test]
    fn a_help_lists_the_flags_its_options_lines_begin_with() {
        for own in [
            "-f",
            "--file",
            "--slot",
            "--publication",
            "--read-only",
            "-h",
            "--help",
        ] {
            assert!(lists(USAGE, own), "{own}");
        }
        // In a line's text, another command's, a part of one, a value.
        for other in [
            "--write",
            "--keep",
            "--elsewhere",
            "--also",
            "--fil",
            "--file,",
            "file",
            "<path>",
            "-",
            "--",
            "",
        ] {
            assert!(!lists(USAGE, other), "{other}");
        }
    }

    #[test]
    fn a_flag_is_no_other_flags_value() {
        let line = args("--file --read-only --slot --elsewhere --file");
        let value = |i, flag| value(&line, i, flag, "tool", |w| lists(USAGE, w));
        let refused = value(1, "--file").unwrap_err();
        assert!(
            refused.contains("--file was given `--read-only`, a flag of tool --"),
            "{refused}"
        );
        // A dash alone refuses nothing: a random token may begin with one.
        assert_eq!(value(3, "--slot").unwrap(), "--elsewhere");
        assert_eq!(value(5, "--file").unwrap_err(), "--file expects a value");
    }

    #[test]
    fn a_flag_holding_one_thing_is_given_once() {
        const HOLDS: [(&str, &str); 1] = [("--rules", "one file holds every rule")];
        let line = args("--rules a --sync 1 --sync 2 --rules b");
        let again = |i| again(&line, i, &HOLDS);
        assert_eq!((again(0), again(2), again(4)), (None, None, None));
        assert_eq!(
            again(6).unwrap(),
            "--rules a second time: one file holds every rule"
        );
    }

    #[test]
    fn a_token_no_request_can_send_is_refused() {
        for taken in ["secret", "a secret", "\tsecret", "gizli-ş", "é"] {
            assert_eq!(carried("T", taken), Ok(()), "{taken:?}");
        }
        for (refused, why) in [
            ("secret\n", "ends in white space"),
            ("secret\r\n", "ends in white space"),
            ("secret ", "ends in white space"),
            ("secret\t", "ends in white space"),
            (" ", "ends in white space"),
            ("two\nlines", "holds a control character"),
            ("\u{7f}", "holds a control character"),
        ] {
            let said = carried("T", refused).unwrap_err();
            assert!(said.starts_with(&format!("T {why}")), "{refused:?}: {said}");
            assert!(said.ends_with("make one with `openssl rand -hex 32`"));
        }
    }

    #[test]
    fn a_number_is_read_as_written_or_refused_with_its_range() {
        let most = usize::MAX >> 20;
        assert_eq!(mib("--m", "0"), Ok(0));
        assert_eq!(mib("--m", &most.to_string()), Ok(most << 20));
        let past = (most + 1).to_string();
        assert_eq!(
            mib("--m", &past),
            Err(format!("--m expects MiB, {most} at most, got `{past}`"))
        );
        assert!(mib("--m", "64M").is_err());

        assert_eq!(seconds("--s", "1"), Ok(Duration::from_secs(1)));
        let most = seconds("--s", "9223372036854775").unwrap();
        assert!(i64::try_from(most.as_millis()).is_ok());
        for refused in ["0", "9223372036854776", "18446744073709551615", "-1", "1s"] {
            assert_eq!(
                seconds("--s", refused),
                Err(format!(
                    "--s expects seconds, 1 to 9223372036854775, got `{refused}`"
                ))
            );
        }
    }

    #[test]
    fn a_duration_is_a_number_and_its_unit() {
        let duration = |v: &str| duration("--keep", "7d", v);
        assert_eq!(duration("90s"), Ok(Duration::from_secs(90)));
        assert_eq!(duration("30m"), Ok(Duration::from_secs(1800)));
        assert_eq!(duration("24h"), Ok(Duration::from_secs(24 * 3600)));
        assert_eq!(duration("36500d"), Ok(Duration::from_secs(36_500 * 86_400)));
        // `7ü`: cut a byte before its end, it was no text, and a panic.
        for refused in [
            "",
            "h",
            "0h",
            "24",
            "24x",
            "1.5h",
            "-1h",
            "1w",
            "7ü",
            "ü",
            "36501d",
            "18446744073709551615d",
        ] {
            assert_eq!(
                duration(refused),
                Err(format!(
                    "--keep expects a duration like 7d, 36500d at most, got `{refused}`"
                ))
            );
        }
    }
}
