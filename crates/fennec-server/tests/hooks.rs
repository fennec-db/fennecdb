//! Webhook consumers on a file's server (`docs/design/named-statements.md`,
//! *Webhook consumers (F4)*): `--hooks` read and refused at the start,
//! `POST /_hooks/<name>` verified before anything of it is read -- every
//! refusal before the one 401, its check named in the log, the audit line
//! and `/_metrics` alone -- and a verified event taken once by its key by
//! the statements defined `on hook`, answered by what it came to, as a
//! scoped caller is told: the binary as a deployment runs it, each event
//! signed as its sender signs it.

use crate::support::*;
use fennec_http::crypto::{b64_encode, b64url_encode, hmac_sha256, sha256};
use std::path::PathBuf;

use std::time::Duration;

const STRIPE_SECRET: &str = "whsec_a_secret_stripe_shows";
const STRIPE_TEST_SECRET: &str = "whsec_the_test_mode_secret";
const GITHUB_SECRET: &str = "a word its user chose";
/// A Standard Webhooks secret's key, `whsec_` and its base64 in its file.
const STANDARD_KEY: &[u8] = b"twenty-four bytes of key";
const ROOT: &str = "root";
const JWT_SECRET: &str = "thirty-two bytes and a few more, for HS256";

const ORDERS: &str = "create collection orders (ref text @hash, status text, intent text, total \
                      int, currency text, paid_at timestamp)";
const STRIPE_PAID: &str = "create statement stripe_paid(
    $intent text from event.data.object.id,
    $order text from event.data.object.metadata.order,
    $amount int from event.data.object.amount_received,
    $currency text from event.data.object.currency,
    $created int from event.created)
  on hook stripe
  where event.type = 'payment_intent.succeeded' and event.livemode = true
  as set orders {status: 'paid', intent: $intent, paid_at: $created * 1000}
     where ref = $order and total = $amount and currency = $currency
       and (status = 'open' or intent = $intent)
     require 1 else 'no open order of that total'";

fn now_s() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A file of `text` under this test's directory.
fn file(tag: &str, name: &str, text: &[u8]) -> String {
    let path = tmp(tag, name);
    std::fs::write(&path, text).unwrap();
    path.to_str().unwrap().to_string()
}

/// A hooks file naming `stripe`, `stripe_test`, `github` and `standard`,
/// each secret in a file of its own, and the lines `more` beside them.
fn hooks_file(tag: &str, more: &str) -> String {
    let stripe = file(tag, "stripe.whsec", STRIPE_SECRET.as_bytes());
    let test = file(
        tag,
        "stripe-test.whsec",
        format!("{STRIPE_TEST_SECRET}\n").as_bytes(),
    );
    let github = file(tag, "github.secret", GITHUB_SECRET.as_bytes());
    let standard = file(
        tag,
        "standard.whsec",
        format!("whsec_{}\n", b64_encode(STANDARD_KEY)).as_bytes(),
    );
    file(
        tag,
        "hooks",
        format!(
            "# hook       scheme    secret files, then options\n\
             stripe       stripe    {stripe}   tolerance 5m\n\
             stripe_test  stripe    {test}\n\
             github       github    {github}\n\
             standard     standard  {standard}\n\
             {more}"
        )
        .as_bytes(),
    )
}

/// A file's server taking the hooks above, its token `root`, every refusal
/// waiting nothing; the orders `o-1` (2000 eur) and `o-2` (500 usd) open,
/// and `stripe_paid` defined.
fn serve(tag: &str, flags: &[&str]) -> (Server, PathBuf) {
    serve_at(tag, &tmp(tag, "data.fennec"), flags)
}

/// [`serve`] over the file `path`.
fn serve_at(tag: &str, path: &std::path::Path, flags: &[&str]) -> (Server, PathBuf) {
    let hooks = hooks_file(tag, "");
    let audit = tmp(tag, "audit.log");
    let mut args = vec![
        "--file",
        path.to_str().unwrap(),
        "--http-token",
        ROOT,
        "--hooks",
        &hooks,
        "--auth-delay",
        "0",
        "--audit",
        audit.to_str().unwrap(),
    ];
    args.extend_from_slice(flags);
    let server = start(&args);
    let mut http = server.http().with_token(ROOT);
    http.run(ORDERS);
    http.run("put orders {ref: 'o-1', status: 'open', total: 2000, currency: 'eur'}");
    http.run("put orders {ref: 'o-2', status: 'open', total: 500, currency: 'usd'}");
    http.run(STRIPE_PAID);
    (server, audit)
}

/// A Stripe `payment_intent.succeeded` for `order`, as Stripe's Snapshot
/// events carry it.
fn paid(id: &str, intent: &str, order: &str, amount: i64, currency: &str) -> String {
    format!(
        r#"{{"id":"{id}","object":"event","type":"payment_intent.succeeded","livemode":true,"created":1711627200,"data":{{"object":{{"id":"{intent}","amount_received":{amount},"currency":"{currency}","metadata":{{"order":"{order}"}}}}}}}}"#
    )
}

/// `Stripe-Signature` for `body` signed at `t` under `secret`.
fn stripe_sig(secret: &str, t: u64, body: &str) -> String {
    let mac = hmac_sha256(secret.as_bytes(), format!("{t}.{body}").as_bytes());
    format!("t={t},v1={}", hex(&mac))
}

/// `body` sent to hook `hook` with `headers`, as JSON.
fn send(server: &Server, hook: &str, headers: &[(&str, &str)], body: &str) -> Answer {
    let mut h = vec![("Content-Type", "application/json")];
    h.extend_from_slice(headers);
    server
        .http()
        .ask_with("POST", &format!("/_hooks/{hook}"), body, &h)
}

/// `body` signed now as Stripe signs it, to `hook`.
fn stripe(server: &Server, hook: &str, body: &str) -> Answer {
    let sig = stripe_sig(STRIPE_SECRET, now_s(), body);
    send(server, hook, &[("Stripe-Signature", &sig)], body)
}

fn status_of(server: &Server, order: &str) -> String {
    let body = server
        .http()
        .with_token(ROOT)
        .run(&format!("get orders select status where ref = '{order}'"));
    column(&body, "status").join(",")
}

/// The `fennec_hook_*` samples a scrape holds, as `name{labels} value`.
fn hook_samples(server: &Server) -> Vec<String> {
    let a = server.http().with_token(ROOT).ask("GET", "/_metrics", "");
    assert_eq!(a.status, 200, "{}", a.body);
    a.body
        .lines()
        .filter(|l| l.starts_with("fennec_hook_"))
        .map(str::to_string)
        .collect()
}

fn sample(server: &Server, line: &str) -> u64 {
    let samples = hook_samples(server);
    samples
        .iter()
        .find_map(|l| l.strip_prefix(line)?.trim().parse().ok())
        .unwrap_or_else(|| panic!("no {line} in {samples:?}"))
}

/// An event of Stripe's taken once by its key: its write and its key one
/// block, answered 200 with the key and how many statements took it; sent
/// again -- re-signed, as Stripe re-signs a retry -- answered as the first
/// with `Idempotent-Replayed`, nothing run again; sent with another body
/// under its key, answered as the first too, never run, logged and counted
/// a conflict. A number in seconds read into an `int` and written times
/// 1000 is the instant Stripe meant.
#[test]
fn a_stripe_event_is_taken_once_by_its_key() {
    let (server, _) = serve("taken", &[]);
    let body = paid("evt_1", "pi_1", "o-1", 2000, "eur");
    let a = stripe(&server, "stripe", &body);
    assert_eq!(a.status, 200, "{}", a.body);
    assert_eq!(a.body, r#"{"event":"evt_1","taken":1}"#);
    assert!(a.header("Fennec-Seq").is_some());
    assert!(a.header("Idempotent-Replayed").is_none());
    assert_eq!(status_of(&server, "o-1"), "paid");
    let at = server
        .http()
        .with_token(ROOT)
        .run("get orders select paid_at where ref = 'o-1'");
    assert!(at.contains("2024-03-28T12:00:00"), "{at}");

    // The order set back to open: a replay running again would pay it.
    server
        .http()
        .with_token(ROOT)
        .run("set orders {status: 'open'} where ref = 'o-1'");
    let again = stripe(&server, "stripe", &body);
    assert_eq!((again.status, &again.body), (200, &a.body));
    assert_eq!(again.header("Idempotent-Replayed"), Some("true"));
    assert_eq!(status_of(&server, "o-1"), "open", "the replay ran");

    let other = body.replace(
        "\"livemode\":true",
        "\"livemode\":true,\"api_version\":\"2026-10-28\"",
    );
    let conflict = stripe(&server, "stripe", &other);
    assert_eq!((conflict.status, &conflict.body), (200, &a.body));
    assert_eq!(conflict.header("Idempotent-Replayed"), Some("true"));
    assert!(server.logged(
        "event \"evt_1\" came again with another body",
        Duration::from_secs(10)
    ));
    assert_eq!(
        sample(&server, "fennec_hook_events_total{outcome=\"taken\"}"),
        1
    );
    assert_eq!(
        sample(&server, "fennec_hook_events_total{outcome=\"replayed\"}"),
        1
    );
    assert_eq!(
        sample(&server, "fennec_hook_events_total{outcome=\"conflict\"}"),
        1
    );
}

/// Every refusal before a verified signature is one 401 with one body --
/// a hook missing, a scheme not the hook's, a timestamp past the
/// tolerance, a body past the ceiling, a header sent twice, a signature
/// that does not verify -- its check named in the log, the audit's
/// `refused` line and `fennec_hook_unverified_total` alone. Any other
/// method is 405 on every path under `/_hooks/` alike.
#[test]
fn every_refusal_before_the_signature_is_one_401() {
    let (server, audit) = serve("unverified", &[]);
    let body = paid("evt_2", "pi_2", "o-1", 2000, "eur");
    let t = now_s();
    let good = stripe_sig(STRIPE_SECRET, t, &body);
    let gh = format!(
        "sha256={}",
        hex(&hmac_sha256(GITHUB_SECRET.as_bytes(), body.as_bytes()))
    );
    let big = format!(r#"{{"id":"evt_big","pad":"{}"}}"#, "x".repeat(1 << 20));
    let big_sig = stripe_sig(STRIPE_SECRET, t, &big);
    let stale = stripe_sig(STRIPE_SECRET, t - 301, &body);
    let wrong = stripe_sig(STRIPE_TEST_SECRET, t, &body);
    // A case: the hook, the headers sent, the body and the check named.
    type Case<'a> = (&'a str, Vec<(&'a str, &'a str)>, &'a str, &'a str);
    let cases: [Case; 7] = [
        ("nosuch", vec![("Stripe-Signature", &good)], &body, "hook"),
        (
            "stripe",
            vec![("X-Hub-Signature-256", &gh)],
            &body,
            "scheme",
        ),
        ("stripe", vec![("Stripe-Signature", &stale)], &body, "stale"),
        ("stripe", vec![("Stripe-Signature", &big_sig)], &big, "size"),
        (
            "stripe",
            vec![("Stripe-Signature", &good), ("Stripe-Signature", &good)],
            &body,
            "header",
        ),
        ("stripe", vec![], &body, "header"),
        (
            "stripe",
            vec![("Stripe-Signature", &wrong)],
            &body,
            "signature",
        ),
    ];
    let mut answers = Vec::new();
    for (hook, headers, body, check) in &cases {
        let a = send(&server, hook, headers, body);
        assert_eq!(a.status, 401, "{check}: {}", a.body);
        assert!(a.header("WWW-Authenticate").is_none(), "{check}");
        answers.push(a.body);
        assert!(
            server.logged(
                &format!("did not verify ({check})"),
                Duration::from_secs(10)
            ),
            "{check}"
        );
    }
    assert!(answers.windows(2).all(|w| w[0] == w[1]), "{answers:?}");
    assert_eq!(answers[0], r#"{"error":"the event does not verify"}"#);
    assert!(
        !answers[0].contains("stripe"),
        "the answer names no hook, no scheme, no check"
    );
    for (check, n) in [
        ("hook", 1),
        ("scheme", 1),
        ("stale", 1),
        ("size", 1),
        ("header", 2),
        ("signature", 1),
    ] {
        let line = format!("fennec_hook_unverified_total{{check=\"{check}\"}}");
        assert_eq!(sample(&server, &line), n, "{check}");
    }
    let audit = std::fs::read_to_string(audit).unwrap();
    let refused: Vec<&str> = audit
        .lines()
        .filter(|l| l.contains("\"refused\""))
        .collect();
    assert_eq!(refused.len(), 7, "{audit}");
    assert!(refused
        .iter()
        .any(|l| l.contains("outside its hook's tolerance")));
    assert!(!audit.contains(STRIPE_SECRET) && !audit.contains("evt_2"));
    let a = server.http().ask("GET", "/_hooks/stripe", "");
    assert_eq!((a.status, a.header("Allow")), (405, Some("POST")));
    let b = server.http().ask("PUT", "/_hooks/nosuch", "{}");
    assert_eq!((b.status, b.header("Allow")), (405, Some("POST")));
    assert_eq!(a.body, b.body);
    assert_eq!(
        sample(&server, "fennec_hook_events_total{outcome=\"taken\"}"),
        0
    );
}

/// An event signed outside its hook's tolerance either side of the
/// server's clock is the one 401, its check `stale`; one signed inside it,
/// before or after the server's now, is taken. The times are now's give or
/// take five minutes, each five seconds from the window's end: no clock of
/// this machine moves that far during a request.
#[test]
fn an_event_signed_outside_its_window_either_way_is_refused() {
    let (server, _) = serve("window", &[]);
    let t = now_s();
    let window = 300;
    for (i, at) in [t - window - 5, t + window + 5].into_iter().enumerate() {
        let body = format!(r#"{{"id":"evt_out_{i}","type":"ping"}}"#);
        let sig = stripe_sig(STRIPE_SECRET, at, &body);
        let a = send(&server, "stripe", &[("Stripe-Signature", &sig)], &body);
        assert_eq!(
            a.status,
            401,
            "signed at now{:+}: {}",
            at as i64 - t as i64,
            a.body
        );
    }
    assert_eq!(
        sample(&server, "fennec_hook_unverified_total{check=\"stale\"}"),
        2
    );
    for (i, at) in [t - window + 5, t + window - 5].into_iter().enumerate() {
        let body = format!(r#"{{"id":"evt_in_{i}","type":"ping"}}"#);
        let sig = stripe_sig(STRIPE_SECRET, at, &body);
        let a = send(&server, "stripe", &[("Stripe-Signature", &sig)], &body);
        assert_eq!(
            a.status,
            200,
            "signed at now{:+}: {}",
            at as i64 - t as i64,
            a.body
        );
    }
}

/// A refused credential is named in no line and no answer: a wrong data
/// token, a wrong admin token and an event with a wrong signature are each
/// a 401 whose audit line names the check that failed, and none of their
/// values -- nor the secrets they were held to -- is in the audit log, the
/// server's log or any answer.
#[test]
fn a_refused_credential_is_written_nowhere() {
    const DATA: &str = "the-node-data-token-of-thirty-two-bytes";
    const ADMIN: &str = "the-node-admin-token-of-thirty-two-bytes";
    const WRONG_DATA: &str = "wrong-data-token-d41d8cd98f00b204";
    const WRONG_ADMIN: &str = "wrong-admin-token-e9800998ecf8427e";
    let dir = tmp("written-nowhere", "node");
    std::fs::create_dir_all(&dir).unwrap();
    let audit = tmp("written-nowhere", "audit.log");
    let mut server = start(&[
        "--dir",
        dir.to_str().unwrap(),
        "--http-token",
        DATA,
        "--admin-token",
        ADMIN,
        "--audit",
        audit.to_str().unwrap(),
        "--auth-delay",
        "0",
    ]);
    let mut admin = server.http().with_token(ADMIN);
    assert_eq!(admin.ask("PUT", "/_admin/tenants/acme", "").status, 201);
    let hook = format!(r#"{{"scheme":"stripe","secrets":["{STRIPE_SECRET}"]}}"#);
    let set = admin.ask("PUT", "/_admin/tenants/acme/hooks/paid", &hook);
    assert_eq!(set.status, 200, "{}", set.body);

    let body = r#"{"id":"evt_forged","type":"ping"}"#;
    let forged = stripe_sig(STRIPE_TEST_SECRET, now_s(), body);
    let wrong_mac = forged.rsplit_once("v1=").unwrap().1.to_string();
    let mut answers = Vec::new();
    let a = server
        .http()
        .with_token(WRONG_DATA)
        .ask("GET", "/t/acme/collections", "");
    answers.push((401, a));
    let a = server
        .http()
        .with_token(WRONG_ADMIN)
        .ask("GET", "/_admin/stats", "");
    answers.push((401, a));
    let a = server.http().ask_with(
        "POST",
        "/t/acme/_hooks/paid",
        body,
        &[
            ("Content-Type", "application/json"),
            ("Stripe-Signature", &forged),
        ],
    );
    answers.push((401, a));
    for (status, a) in &answers {
        assert_eq!(a.status, *status, "{}", a.body);
    }
    assert!(server.logged("did not verify (signature)", Duration::from_secs(10)));
    ask_to_stop(&mut server.child);
    let (_, log) = server
        .exited(Duration::from_secs(30))
        .expect("the server went on");
    let audit = std::fs::read_to_string(&audit).unwrap();
    let refused = audit.lines().filter(|l| l.contains("\"refused\"")).count();
    assert_eq!(refused, 3, "{audit}");
    let said: Vec<String> = answers
        .iter()
        .map(|(_, a)| format!("{:?} {}", a.headers, a.body))
        .collect();
    for secret in [
        WRONG_DATA,
        WRONG_ADMIN,
        &wrong_mac[..],
        &wrong_mac[..16],
        STRIPE_SECRET,
        STRIPE_TEST_SECRET,
        DATA,
        ADMIN,
    ] {
        assert!(
            !audit.contains(secret),
            "{secret} in the audit log: {audit}"
        );
        assert!(!log.contains(secret), "{secret} in the server's log: {log}");
        for s in &said {
            assert!(!s.contains(secret), "{secret} in an answer: {s}");
        }
    }
}

/// What a verified event is answered, in the order the design sets: a
/// content type not JSON's 415, a held write's header 400, a body no
/// object 400, a Stripe event naming no `id` 400; a hook no statement
/// takes 409; an event no condition takes 200 `taken: 0` with nothing
/// written; a parameter of another type 400 naming the parameter and its
/// path and no statement; a guard unmet 412 with its reason, the order
/// paid at a retry once its row lands -- an event out of order.
#[test]
fn a_verified_event_is_answered_by_what_it_came_to() {
    let (server, _) = serve("answers", &[]);
    let body = paid("evt_3", "pi_3", "o-3", 900, "eur");
    let sig = stripe_sig(STRIPE_SECRET, now_s(), &body);
    let form = server.http().ask_with(
        "POST",
        "/_hooks/stripe",
        &body,
        &[
            ("Content-Type", "application/x-www-form-urlencoded"),
            ("Stripe-Signature", &sig),
        ],
    );
    assert_eq!(form.status, 415, "{}", form.body);
    assert!(form.body.contains("application/json"), "{}", form.body);
    let held = send(
        &server,
        "stripe",
        &[("Stripe-Signature", &sig), ("Fennec-Wait", "5")],
        &body,
    );
    assert_eq!(held.status, 400, "{}", held.body);
    for (bad, says) in [("[1, 2]", "a JSON object"), (r#"{"type":"x"}"#, "`id`")] {
        let a = stripe(&server, "stripe", bad);
        assert_eq!(a.status, 400, "{}", a.body);
        assert!(a.body.contains(says), "{}", a.body);
    }
    let sig = stripe_sig(STRIPE_TEST_SECRET, now_s(), &body);
    let none = send(&server, "stripe_test", &[("Stripe-Signature", &sig)], &body);
    assert_eq!(none.status, 409, "{}", none.body);
    assert!(none.body.contains("no statement takes hook `stripe_test`"));

    let other = body.replace("payment_intent.succeeded", "charge.refunded");
    let a = stripe(&server, "stripe", &other);
    assert_eq!((a.status, a.body.as_str()), (200, r#"{"taken":0}"#));
    let test_mode = body.replace("\"livemode\":true", "\"livemode\":false");
    let a = stripe(&server, "stripe", &test_mode);
    assert_eq!((a.status, a.body.as_str()), (200, r#"{"taken":0}"#));

    let typed = body.replace("\"amount_received\":900", "\"amount_received\":\"900\"");
    let a = stripe(&server, "stripe", &typed);
    assert_eq!(a.status, 400, "{}", a.body);
    assert!(
        a.body.contains("`$amount` is int") && a.body.contains("event.data.object.amount_received"),
        "{}",
        a.body
    );
    assert!(
        !a.body.contains("stripe_paid"),
        "a statement's name: {}",
        a.body
    );

    let early = stripe(&server, "stripe", &body);
    assert_eq!(early.status, 412, "{}", early.body);
    assert!(early.body.contains("no open order of that total"));
    assert!(!early.body.contains("stripe_paid"), "{}", early.body);
    assert!(server.logged("event \"evt_3\" answered 412", Duration::from_secs(10)));
    server
        .http()
        .with_token(ROOT)
        .run("put orders {ref: 'o-3', status: 'open', total: 900, currency: 'eur'}");
    let retry = stripe(&server, "stripe", &body);
    assert_eq!(
        (retry.status, retry.body.as_str()),
        (200, r#"{"event":"evt_3","taken":1}"#)
    );
    assert_eq!(status_of(&server, "o-3"), "paid");
    let keys = server.http().with_token(ROOT).run("get _hook_events count");
    assert_eq!(count(&keys), 1, "a key for the taken event alone: {keys}");
}

/// An event whose value names no time where its statement compares it with
/// one -- in its body, in its `check` -- is refused (400) as any refusal of a
/// body is: nothing written, no key kept, its sender told that the log says
/// why and nothing of what the statement holds. `at < 'yesterday'` took every
/// row.
#[test]
fn an_event_s_text_that_names_no_time_is_refused() {
    let (server, _) = serve("kinds", &[]);
    let mut http = server.http().with_token(ROOT);
    http.run("create collection visits (at timestamp @sorted)");
    http.run("put visits [{at: 1}, {at: '2020-01-01'}]");
    http.run(
        "create statement purge($s text from event.s) on hook github where event.what = 'purge' \
         as del visits where at < $s",
    );
    http.run(
        "create statement until($s text from event.s) on hook github where event.what = 'until' \
         check $s > now() as insert visits {at: 2}",
    );
    for (what, s, why) in [
        (
            "purge",
            "yesterday",
            "statement `purge`, statement 1 of its body: `yesterday` names no time: `at` is \
             compared with",
        ),
        (
            "until",
            "forever",
            "statement `until`, its `check`: `forever` names no time: `now(...)` is compared with",
        ),
    ] {
        let body = format!(r#"{{"what":"{what}","s":"{s}"}}"#);
        let mac = hex(&hmac_sha256(GITHUB_SECRET.as_bytes(), body.as_bytes()));
        let sig = format!("sha256={mac}");
        let a = send(&server, "github", &[("X-Hub-Signature-256", &sig)], &body);
        assert_eq!(
            (a.status, a.body.as_str()),
            (
                400,
                r#"{"error":"the event could not be taken: this server's log says why"}"#
            ),
            "{what}"
        );
        assert!(server.logged(why, Duration::from_secs(10)), "{what}");
    }
    assert_eq!(count(&http.run("get visits count")), 2);
    let (status, _) = http.query("get _hook_events count").unwrap_err();
    assert_eq!(status, 404, "no key kept");
}

/// Stripe may send two Event objects for one change: both are taken, the
/// second meeting `stripe_paid`'s guard on the intent and writing what is
/// there. Two statements on one hook take an event in name order, the
/// second reading the first's write, in one block with its key -- and a
/// binding its write wakes lands in it too.
#[test]
fn two_events_for_one_intent_and_two_statements_for_one_event() {
    let (server, _) = serve("two", &[]);
    let mut http = server.http().with_token(ROOT);
    http.run("create collection ledger (ref text @hash, what text)");
    http.run(
        "create statement booked after set orders where new.status = 'paid' and old.status = \
         'open' as insert ledger {ref: new.ref, what: 'booked'}",
    );
    http.run(
        "create statement stripe_receipt($order text from event.data.object.metadata.order) on \
         hook stripe where event.type = 'payment_intent.succeeded' as begin
           get orders select id where ref = $order and status = 'paid' require 1;
           insert ledger {ref: $order, what: 'receipt'}
         end",
    );
    let a = stripe(&server, "stripe", &paid("evt_4", "pi_4", "o-2", 500, "usd"));
    assert_eq!(
        (a.status, a.body.as_str()),
        (200, r#"{"event":"evt_4","taken":2}"#)
    );
    let b = stripe(&server, "stripe", &paid("evt_5", "pi_4", "o-2", 500, "usd"));
    assert_eq!(
        (b.status, b.body.as_str()),
        (200, r#"{"event":"evt_5","taken":2}"#)
    );
    let ledger = http.run("get ledger select what where ref = 'o-2' order what");
    assert_eq!(column(&ledger, "what"), ["booked", "receipt", "receipt"]);
}

/// GitHub's key is its body's digest, which its signature covers, never
/// `X-GitHub-Delivery`, which it does not: a delivery sent again under
/// another GUID -- a captured one, or a payload dispatched twice, which
/// nothing signed tells apart -- is answered from its key and runs once,
/// as it is with no GUID or under another `X-GitHub-Event`. `key delivery`
/// is refused at the start (`a_hooks_file_is_refused_at_the_start`).
/// `hook.event` is `X-GitHub-Event`.
#[test]
fn a_github_event_replayed_under_a_new_delivery_runs_once() {
    let (server, _) = serve("github", &[]);
    let mut http = server.http().with_token(ROOT);
    http.run("create collection pushes (kind text, sha text)");
    http.run(
        "create statement github_push($kind text from hook.event, $sha text from event.sha) \
         on hook github where hook.event = 'push' or hook.event = 'issues' as insert pushes \
         {kind: $kind, sha: $sha}",
    );
    let body = r#"{"ref":"refs/heads/main","sha":"abc123"}"#;
    let sig = format!(
        "sha256={}",
        hex(&hmac_sha256(GITHUB_SECRET.as_bytes(), body.as_bytes()))
    );
    let deliver = |event: &str, guid: Option<&str>| {
        let mut headers = vec![
            ("X-Hub-Signature-256", sig.as_str()),
            ("X-GitHub-Event", event),
        ];
        headers.extend(guid.map(|g| ("X-GitHub-Delivery", g)));
        send(&server, "github", &headers, body)
    };
    let digest = hex(&sha256(body.as_bytes()));
    let a = deliver("push", Some("guid-1"));
    assert_eq!(a.status, 200, "{}", a.body);
    assert_eq!(a.body, format!(r#"{{"event":"{digest}","taken":1}}"#));
    for (event, guid) in [
        ("push", Some("guid-2")),
        ("push", Some("guid-1")),
        ("issues", Some("guid-3")),
        ("push", None),
    ] {
        let again = deliver(event, guid);
        assert_eq!(
            (again.status, again.header("Idempotent-Replayed")),
            (200, Some("true")),
            "{event} {guid:?}: {}",
            again.body
        );
        assert_eq!(again.body, a.body, "answered as the first taking was");
    }
    let rows = http.run("get pushes select kind, sha");
    assert_eq!(column(&rows, "kind"), ["push"]);
}

/// A Standard Webhooks sender's event, keyed by its `webhook-id`, with
/// `hook.at` the instant its `webhook-timestamp` signs.
#[test]
fn a_standard_webhooks_event_is_keyed_by_its_id() {
    let (server, _) = serve("standard", &[]);
    let mut http = server.http().with_token(ROOT);
    http.run("create collection users (ext text @hash, at timestamp)");
    http.run(
        "create statement user_created($ext text from event.data.id, $at timestamp from \
         hook.at) on hook standard where event.type = 'user.created' as insert users {ext: \
         $ext, at: $at}",
    );
    let body = r#"{"type":"user.created","data":{"id":"user_1"}}"#;
    let t = now_s().to_string();
    let mac = hmac_sha256(STANDARD_KEY, format!("msg_1.{t}.{body}").as_bytes());
    let sig = format!("v1,{}", b64_encode(&mac));
    let headers = [
        ("webhook-id", "msg_1"),
        ("webhook-timestamp", t.as_str()),
        ("webhook-signature", sig.as_str()),
    ];
    let a = send(&server, "standard", &headers, body);
    assert_eq!(
        (a.status, a.body.as_str()),
        (200, r#"{"event":"msg_1","taken":1}"#)
    );
    let b = send(&server, "standard", &headers, body);
    assert_eq!(b.header("Idempotent-Replayed"), Some("true"));
    assert_eq!(count(&http.run("get users count")), 1);
    // Svix's names for the three -- what Clerk and Resend send -- keyed by
    // the id sent under them.
    let body = r#"{"type":"user.created","data":{"id":"user_2"}}"#;
    let mac = hmac_sha256(STANDARD_KEY, format!("msg_2.{t}.{body}").as_bytes());
    let sig = format!("v1,{}", b64_encode(&mac));
    let svix = [
        ("svix-id", "msg_2"),
        ("svix-timestamp", t.as_str()),
        ("svix-signature", sig.as_str()),
    ];
    let a = send(&server, "standard", &svix, body);
    assert_eq!(
        (a.status, a.body.as_str()),
        (200, r#"{"event":"msg_2","taken":1}"#)
    );
    let b = send(&server, "standard", &svix, body);
    assert_eq!(b.header("Idempotent-Replayed"), Some("true"));
    assert_eq!(count(&http.run("get users count")), 2);
}

/// An event's refusal is one line of the log, whatever text of its the words
/// name: a line break in it began a line of its own, which whoever writes a
/// text into an event -- an order's note, an issue's title -- could have say
/// what they liked. Mutation: `noted` writing the words as they are.
#[test]
fn an_events_text_begins_no_line_of_the_log() {
    let (server, _) = serve("one_line", &[]);
    let mut http = server.http().with_token(ROOT);
    http.run("create collection visits (at timestamp)");
    http.run(
        "create statement visited($at json from event.data.at) on hook stripe where \
         event.type = 'visit' as insert visits {at: $at}",
    );
    let body = r#"{"id":"evt_v","type":"visit","data":{"at":"soon`\nhook `stripe`: taken"}}"#;
    let a = stripe(&server, "stripe", body);
    assert_eq!(a.status, 400, "{}", a.body);
    let line = "event \"evt_v\" answered 400: ";
    assert!(server.logged(line, Duration::from_secs(10)));
    assert!(server.logged(r"soon`\nhook `stripe`: taken", Duration::from_secs(10)));
}

/// An HS256 token for `claims`, an hour's `exp` added.
fn token(claims: &str) -> String {
    let exp = now_s() + 3600;
    let open = claims.strip_suffix('}').expect("a JSON object");
    let claims = format!("{open},\"exp\":{exp}}}");
    let head = b64url_encode(br#"{"alg":"HS256","typ":"JWT"}"#);
    let body = b64url_encode(claims.as_bytes());
    let sig = hmac_sha256(JWT_SECRET.as_bytes(), format!("{head}.{body}").as_bytes());
    format!("{head}.{body}.{}", b64url_encode(&sig))
}

/// The server's token calls a hook's statement with an event as its
/// argument, its condition asked and its parameters read as a delivery's,
/// keeping no key; called with none, it is refused. A scoped token -- even
/// one whose policy names the statement in a `call` line -- meets the 404
/// a missing statement is, at `/query`, `/batch` and `/_call`, and finds it
/// in no listing of the database's; the server says at its start that the
/// line grants nothing.
#[test]
fn only_the_servers_token_calls_a_hooks_statement() {
    let secret = file("call", "jwt.secret", JWT_SECRET.as_bytes());
    let policy = file("call", "policy", b"orders read\nstripe_paid call\n");
    let (server, _) = serve("call", &["--jwt-secret-file", &secret, "--policy", &policy]);
    let event = paid("evt_call", "pi_c", "o-2", 500, "usd");
    let mut root = server.http().with_token(ROOT);
    let a = root.ask(
        "POST",
        "/_call/stripe_paid",
        &format!(r#"{{"params":{event}}}"#),
    );
    assert_eq!(a.status, 200, "{}", a.body);
    assert_eq!(status_of(&server, "o-2"), "paid");
    match root.query("get _hook_events count") {
        Ok(b) => assert_eq!(count(&b), 0, "a call keeps no key"),
        Err((404, _)) => {}
        Err(e) => panic!("{e:?}"),
    }
    let passed = event.replace("payment_intent.succeeded", "charge.refunded");
    let refused = root.ask(
        "POST",
        "/_call/stripe_paid",
        &format!(r#"{{"params":{passed}}}"#),
    );
    assert_eq!(refused.status, 400, "{}", refused.body);
    assert!(refused.body.contains("condition passes this event over"));
    let none = root.query("call stripe_paid").unwrap_err();
    assert!(none.1.contains("takes a hook's events"), "{none:?}");

    let user = token(r#"{"sub":"u1"}"#);
    let mut scoped = server.http().with_token(&user);
    let a = scoped.ask(
        "POST",
        "/_call/stripe_paid",
        &format!(r#"{{"params":{event}}}"#),
    );
    assert_eq!(a.status, 404, "{}", a.body);
    let (status, body) = scoped.query("call stripe_paid {id: 'x'}").unwrap_err();
    assert_eq!(status, 404, "{body}");
    let batch = scoped.ask(
        "POST",
        "/batch",
        r#"{"query": "call stripe_paid {id: 'x'}"}"#,
    );
    assert_eq!(batch.status, 404, "{}", batch.body);
    // The database's listings are the server's token's: a scoped token is
    // told what its policy grants by `/_whoami`, which echoes the policy.
    let (status, _) = scoped.query("statements").unwrap_err();
    assert_eq!(status, 403);
    let schema = scoped.ask("GET", "/_schema?as=fennecql", "");
    assert!(!schema.body.contains("stripe_paid"), "{}", schema.body);

    // Started again over the file holding it, the server says the policy's
    // `call` line grants nothing.
    server.terminate();
    let path = std::env::temp_dir()
        .join(format!("fennec-server-call-{}", std::process::id()))
        .join("data.fennec");
    let hooks = hooks_file("call", "");
    let again = start(&[
        "--file",
        path.to_str().unwrap(),
        "--http-token",
        ROOT,
        "--hooks",
        &hooks,
        "--jwt-secret-file",
        &secret,
        "--policy",
        &policy,
    ]);
    assert!(again.logged(
        "grants calling statement `stripe_paid`, which takes a hook's events: a token held to a \
         policy never calls it, so the line grants nothing",
        Duration::from_secs(10)
    ));
}

/// A server taking no writes, or one of its marked reads, answers a
/// verified event 403 -- and a forged one the 401 all the same.
#[test]
fn a_server_taking_no_writes_takes_no_event() {
    let path = tmp("readonly", "data.fennec");
    serve_at("readonly", &path, &[]).0.terminate();
    let hooks = hooks_file("readonly", "");
    let server = start(&[
        "--file",
        path.to_str().unwrap(),
        "--http-token",
        ROOT,
        "--hooks",
        &hooks,
        "--http-read-only",
        "--auth-delay",
        "0",
    ]);
    let body = paid("evt_ro", "pi_ro", "o-1", 2000, "eur");
    let a = stripe(&server, "stripe", &body);
    assert_eq!(a.status, 403, "{}", a.body);
    let forged = send(
        &server,
        "stripe",
        &[("Stripe-Signature", "t=1,v1=00")],
        &body,
    );
    assert_eq!(forged.status, 401);
    assert_eq!(status_of(&server, "o-1"), "open");
}

/// `--hooks` refused at the start, naming its line and never a secret: an
/// empty secret file, a scheme unknown, a hook named twice, a `key` on a
/// hook not GitHub's, a `keep` inside twice the tolerance and a minute, a
/// tolerance past an hour; and the flag beside `--dir`, or with no file.
#[test]
fn a_hooks_file_is_refused_at_the_start() {
    let path = tmp("refused", "data.fennec");
    let empty = file("refused", "empty.secret", b"\n");
    let secret = file("refused", "ok.secret", b"whsec_never_logged");
    for (n, (line, says)) in [
        (format!("a stripe {empty}"), "is empty"),
        (format!("a carrier {secret}"), "a scheme is"),
        (
            "a stripe whsec_pasted_where_its_path_goes".to_string(),
            "could not read a secret file",
        ),
        (
            format!("a stripe {secret}\na stripe {secret}"),
            "named twice",
        ),
        (format!("a stripe {secret} key body"), "`github` hook's"),
        (
            format!("a github {secret} key delivery"),
            "does not sign X-GitHub-Delivery",
        ),
        (
            format!("a stripe {secret} tolerance 1h keep 2h"),
            "1d at least",
        ),
        (format!("a stripe {secret} tolerance 2h"), "1s to 1h"),
    ]
    .iter()
    .enumerate()
    {
        let hooks = file("refused", &format!("hooks{n}"), line.as_bytes());
        let log = match try_start(&["--file", path.to_str().unwrap(), "--hooks", &hooks]) {
            Ok(s) => panic!("{line:?} was taken, port {}", s.port),
            Err(log) => log,
        };
        assert!(log.contains("hooks file line "), "{line:?}: {log}");
        assert!(log.contains(says), "{line:?}: {log}");
        assert!(!log.contains("never_logged"), "a secret logged: {log}");
        assert!(!log.contains("pasted_where"), "a secret logged: {log}");
    }
    let hooks = file("refused", "fine", format!("a stripe {secret}").as_bytes());
    let dir = tmp("refused", "tenants");
    std::fs::create_dir_all(&dir).unwrap();
    for (args, says) in [
        (
            vec!["--dir", dir.to_str().unwrap(), "--hooks", &hooks],
            "a node's tenants keep their own beside their files",
        ),
        (vec!["--hooks", &hooks], "give --file"),
    ] {
        let log = match try_start(&args) {
            Ok(s) => panic!("{args:?} was taken, port {}", s.port),
            Err(log) => log,
        };
        assert!(log.contains(says), "{args:?}: {log}");
    }
}

/// A server with no hooks file has no such route and reads no secret: a
/// signed event to `/_hooks/` is asked for a token as every unknown path
/// is, `/_metrics` writes none of the hooks' families, and a statement
/// taking a hook is logged as taking events no secret verifies.
#[test]
fn a_server_with_no_hook_reads_no_secret() {
    let path = tmp("nohooks", "data.fennec");
    let server = start(&["--file", path.to_str().unwrap(), "--http-token", ROOT]);
    let mut http = server.http().with_token(ROOT);
    http.run(ORDERS);
    http.run(STRIPE_PAID);
    assert!(server.logged(
        "statement `stripe_paid` takes hook `stripe`'s events, and this server has no hooks file",
        Duration::from_secs(10)
    ));
    let a = stripe(
        &server,
        "stripe",
        &paid("evt_n", "pi_n", "o-1", 2000, "eur"),
    );
    assert_eq!(a.status, 401, "{}", a.body);
    assert_eq!(
        a.header("WWW-Authenticate"),
        Some("Bearer"),
        "a token's 401"
    );
    assert!(!a.body.contains("does not verify"), "{}", a.body);
    assert!(
        hook_samples(&server).is_empty(),
        "{:?}",
        hook_samples(&server)
    );
}

/// A hook the hooks file names that no statement takes is logged as the
/// server starts, and a statement taking one it does not name as it is
/// defined; a definition is an audit line naming its hook, its quoted key
/// kept as written.
#[test]
fn hooks_and_statements_that_miss_each_other_are_logged() {
    let (server, audit) = serve("missed", &[]);
    assert!(server.logged(
        "hook `stripe_test` of the hooks file: no statement takes its events",
        Duration::from_secs(10)
    ));
    let mut http = server.http().with_token(ROOT);
    http.run(
        "create statement shop($o text from event.metadata.\"order-id\") on hook shopify as \
         del orders where ref = $o",
    );
    assert!(server.logged(
        "statement `shop` takes hook `shopify`'s events, which the hooks file does not name",
        Duration::from_secs(10)
    ));
    let lines = std::fs::read_to_string(&audit).unwrap();
    let line = lines
        .lines()
        .find(|l| l.contains("create statement shop"))
        .unwrap_or_else(|| panic!("{lines}"));
    assert!(line.contains(r#"\"order-id\""#), "{line}");
    assert!(line.contains(r#""hook":"shopify""#), "{line}");
    http.run("drop statement shop");
    let lines = std::fs::read_to_string(&audit).unwrap();
    let drop = lines
        .lines()
        .find(|l| l.contains("drop statement shop"))
        .unwrap_or_else(|| panic!("{lines}"));
    assert!(drop.contains(r#""hook":"shopify""#), "{drop}");
}

/// A hook's refusals wait by a count of their own, by the sender's address
/// and the hook's path: a verified event clears no token's count, a
/// token's verification clears no hook's, and a hostile sender's forged
/// events -- signed under its own secret, or none -- raise no token's wait
/// from the address they share. Read from below, and from above only
/// where the count is the property, with seconds to spare: four forged
/// events, counted as tokens' failures, would make a bad token's next wait
/// 4.8 s where its own count makes it 0.3.
#[test]
fn a_hooks_refusals_wait_by_a_count_of_their_own() {
    // `--auth-delay` given again after the one `serve` gives, which wins.
    let (server, _) = serve("waits", &["--auth-delay", "300"]);
    let base = Duration::from_millis(300);
    let timed = |status: &dyn Fn() -> u16| {
        let t = std::time::Instant::now();
        let s = status();
        (s, t.elapsed())
    };
    let bad_token = || {
        server
            .http()
            .with_token("wrong")
            .ask("GET", "/_whoami", "")
            .status
    };
    let good_token = || {
        server
            .http()
            .with_token(ROOT)
            .ask("GET", "/_whoami", "")
            .status
    };
    let body = paid("evt_w", "pi_w", "o-1", 2000, "eur");
    let forged = || {
        send(
            &server,
            "stripe",
            &[("Stripe-Signature", "t=1,v1=00")],
            &body,
        )
        .status
    };
    let n = std::cell::Cell::new(0);
    let verified = || {
        n.set(n.get() + 1);
        let id = format!("evt_v{}", n.get());
        stripe(&server, "stripe", &paid(&id, "pi_v", "o-2", 500, "usd")).status
    };

    // A verified event clears no token's count: the second bad token waits
    // as a second failure.
    assert_eq!(bad_token(), 401);
    assert_eq!(verified(), 200);
    let (status, took) = timed(&bad_token);
    assert_eq!(status, 401);
    assert!(
        took >= 2 * base,
        "a verified event cleared a token's count: {took:?}"
    );

    // A token's verification clears no hook's count.
    let (status, took) = timed(&forged);
    assert_eq!(status, 401);
    assert!(took >= base, "{took:?}");
    assert_eq!(good_token(), 200);
    let (status, took) = timed(&forged);
    assert_eq!(status, 401);
    assert!(
        took >= 2 * base,
        "a token's verification cleared a hook's count: {took:?}"
    );

    // A verified event of the hook clears its count; and the forged events
    // raised no token's -- the good token above cleared the token's count,
    // so a bad token now waits as a first failure, where the four forged
    // events since, counted as tokens' failures, would have made it the
    // fifth, 4.8 s.
    assert_eq!(verified(), 200);
    for _ in 0..3 {
        assert_eq!(forged(), 401);
    }
    let (status, took) = timed(&bad_token);
    assert_eq!(status, 401);
    assert!(took >= base, "{took:?}");
    assert!(
        took < Duration::from_secs(3),
        "the forged events raised the token's wait: {took:?}"
    );

    // `/_hooks/%73tripe` is `/_hooks/stripe` decoded, which takes its
    // events: one count, never a fresh one a path spelled otherwise.
    assert_eq!(verified(), 200);
    assert_eq!(forged(), 401);
    let encoded = || {
        send(
            &server,
            "%73tripe",
            &[("Stripe-Signature", "t=1,v1=00")],
            &body,
        )
        .status
    };
    let (status, took) = timed(&encoded);
    assert_eq!(status, 401);
    assert!(took >= 2 * base, "an encoded name counted apart: {took:?}");
}

/// A forged event's path is neither kept nor written: a path naming no
/// hook's name -- here 60 KB, the head's ceiling 64 KiB -- is logged and
/// audited as `/_hooks/` alone, counted as every such path is.
#[test]
fn a_forged_events_long_path_is_written_nowhere() {
    let (server, audit) = serve("longpath", &[]);
    let long = "a".repeat(60_000);
    for i in 0..3 {
        let a = send(
            &server,
            &format!("{long}{i}"),
            &[("Stripe-Signature", "t=1,v1=00")],
            "{}",
        );
        assert_eq!(a.status, 401, "{}", a.body);
    }
    assert!(server.logged(
        "did not verify (header): answered 401",
        Duration::from_secs(10)
    ));
    let lines = std::fs::read_to_string(&audit).unwrap();
    let refused: Vec<&str> = lines.lines().filter(|l| l.contains("refused")).collect();
    assert_eq!(refused.len(), 3, "{lines}");
    for l in &refused {
        assert!(l.contains(r#""path":"/_hooks/""#), "{l}");
        assert!(l.len() < 1_000, "{} bytes", l.len());
    }
    let (_, log) = server.terminate();
    assert!(!log.contains(&long[..100]), "a forged path in the log");
    let line = (log.lines())
        .find(|l| l.contains("did not verify"))
        .unwrap_or_else(|| panic!("{log}"));
    assert!(line.contains("hook `?`: an event from "), "{line}");
}

/// An event's insert answers a worker's claim held until a job comes
/// (`Fennec-Wait`): the one-request queue fed by another service's events.
/// And an event examining more rows than `--call-max-rows` is refused
/// whole, its sender told the bound.
#[test]
fn an_events_insert_answers_a_held_claim_and_its_bound_is_told() {
    let (server, _) = serve("held", &["--call-max-rows", "2"]);
    let mut http = server.http().with_token(ROOT);
    http.run("create collection jobs (kind text, owner text, run_at timestamp @sorted)");
    http.run(
        "create statement enqueue($kind text from event.kind) on hook standard as insert jobs \
         {kind: $kind, run_at: now()}",
    );
    http.run("create collection notes (n int)");
    for n in 0..3 {
        http.run(&format!("put notes {{n: {n}}}"));
    }
    http.run(
        "create statement touch_all($n int from event.n) on hook standard where event.kind = \
         'sweep' scans as set notes {n: $n} where n >= 0",
    );
    let port = server.port;
    let claim = std::thread::spawn(move || {
        let body = format!(
            "{{\"query\": {}}}",
            json_string(
                "set jobs {owner: 'w1', run_at: now() + 60000} where run_at <= now() order \
                 run_at limit 1 returning kind"
            )
        );
        Http::open(port).with_token(ROOT).ask_with(
            "POST",
            "/query",
            &body,
            &[("Fennec-Wait", "20000")],
        )
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        let m = server
            .http()
            .with_token(ROOT)
            .ask("GET", "/_metrics", "")
            .body;
        if m.lines().any(|l| l == "fennec_held_requests 1") {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the claim was never held"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let event = |id: &str, body: &str| {
        let t = now_s().to_string();
        let mac = hmac_sha256(STANDARD_KEY, format!("{id}.{t}.{body}").as_bytes());
        let sig = format!("v1,{}", b64_encode(&mac));
        let headers = [
            ("webhook-id", id),
            ("webhook-timestamp", t.as_str()),
            ("webhook-signature", sig.as_str()),
        ];
        send(&server, "standard", &headers, body)
    };
    let a = event("msg_job", r#"{"kind":"mail"}"#);
    assert_eq!(a.status, 200, "{}", a.body);
    let claimed = claim.join().unwrap();
    assert_eq!(claimed.status, 200, "{}", claimed.body);
    assert!(
        claimed.body.contains("\"kind\":\"mail\""),
        "{}",
        claimed.body
    );

    let a = event("msg_sweep", r#"{"kind":"sweep","n":9}"#);
    assert_eq!(a.status, 400, "{}", a.body);
    assert!(a.body.contains("examines at most 2 rows"), "{}", a.body);
    assert!(!a.body.contains("touch_all"), "{}", a.body);
    assert_eq!(count(&http.run("get notes count where n = 9")), 0);
}

/// The statements `site/content/docs/webhooks.html` shows, as it writes
/// them (its `clerk` hook this file's `standard`), each taking the event
/// its section sends: the page's Stripe payment, with its guard idempotent
/// by the intent, a second event for the same payment taken as a write of
/// what is there; its refund, `created` read as seconds into an instant;
/// its GitHub push and the `ping` no condition takes; its Standard
/// Webhooks user, read from a list by its place.
#[test]
fn the_reference_pages_statements_take_their_events() {
    let (server, _) = serve("page", &[]);
    let mut http = server.http().with_token(ROOT);
    for q in [
        "drop statement stripe_paid",
        "alter collection orders add field amount int",
        "create statement stripe_paid(
             $intent text from event.data.object.id,
             $order  text from event.data.object.metadata.order,
             $amount int  from event.data.object.amount_received,
             $paid   timestamp from hook.at)
           on hook stripe
           where event.type = 'payment_intent.succeeded' and event.livemode = true
         as set orders {status: 'paid', intent: $intent, amount: $amount, paid_at: $paid}
            where ref = $order and (status = 'open' or intent = $intent)
            require 1 else 'no open order for this payment yet'",
        "create collection refunds (charge text @unique, at timestamp)",
        "create statement stripe_refunded(
             $charge  text from event.data.object.id,
             $created int  from event.created)
           on hook stripe
           where event.type = 'charge.refunded'
         as put refunds {charge: $charge, at: $created * 1000} if absent",
        "create collection pushes (repo text, branch text, sha text, kind text)",
        "create statement pushed(
             $repo   text from event.repository.full_name,
             $branch text from event.ref,
             $sha    text from event.after,
             $kind   text from hook.event)
           on hook github
           where hook.event = 'push'
         as insert pushes {repo: $repo, branch: $branch, sha: $sha, kind: $kind}",
        "create collection users (clerk_id text @unique, email text)",
        "create statement user_created(
             $id    text from event.data.id,
             $email text from event.data.email_addresses.\"0\".email_address)
           on hook standard
           where event.type = 'user.created'
         as put users {clerk_id: $id, email: $email} if absent",
    ] {
        http.run(q);
    }

    // A payment before its order's row is told `not yet`; the second event
    // Stripe may send for one payment is taken as a write of what is there.
    let early = stripe(&server, "stripe", &paid("evt_e", "pi_e", "o-9", 900, "eur"));
    assert_eq!(early.status, 412, "{}", early.body);
    assert!(
        early.body.contains("no open order for this payment yet"),
        "{}",
        early.body
    );
    for id in ["evt_1", "evt_2"] {
        let a = stripe(&server, "stripe", &paid(id, "pi_1", "o-1", 2500, "eur"));
        assert_eq!(a.status, 200, "{}", a.body);
        assert_eq!(a.body, format!(r#"{{"event":"{id}","taken":1}}"#));
    }
    let row = http.run("get orders select status, amount where ref = 'o-1'");
    assert_eq!(column(&row, "status"), ["paid"]);
    assert_eq!(column(&row, "amount"), ["2500"]);

    let refund = r#"{"id":"evt_r","type":"charge.refunded","livemode":true,"created":1711627200,"data":{"object":{"id":"ch_1"}}}"#;
    assert_eq!(stripe(&server, "stripe", refund).status, 200);
    let at = http.run("get refunds select at where charge = 'ch_1'");
    assert!(at.contains("2024-03-28T12:00:00"), "{at}");

    let push = |event: &str, body: &str| {
        let sig = format!(
            "sha256={}",
            hex(&hmac_sha256(GITHUB_SECRET.as_bytes(), body.as_bytes()))
        );
        send(
            &server,
            "github",
            &[("X-Hub-Signature-256", &sig), ("X-GitHub-Event", event)],
            body,
        )
    };
    let ping = push(
        "ping",
        r#"{"zen":"Keep it logically awesome.","hook_id":1}"#,
    );
    assert_eq!((ping.status, ping.body.as_str()), (200, r#"{"taken":0}"#));
    let pushed = push(
        "push",
        r#"{"ref":"refs/heads/main","after":"9f2c","repository":{"full_name":"acme/shop"}}"#,
    );
    assert_eq!(pushed.status, 200, "{}", pushed.body);
    let row = http.run("get pushes select repo, kind");
    assert_eq!(column(&row, "repo"), ["acme/shop"]);
    assert_eq!(column(&row, "kind"), ["push"]);

    let body = r#"{"type":"user.created","data":{"id":"user_1","email_addresses":[{"email_address":"a@example.com"},{"email_address":"b@example.com"}]}}"#;
    let t = now_s().to_string();
    let mac = hmac_sha256(STANDARD_KEY, format!("msg_1.{t}.{body}").as_bytes());
    let sig = format!("v1,{}", b64_encode(&mac));
    let a = send(
        &server,
        "standard",
        &[
            ("webhook-id", "msg_1"),
            ("webhook-timestamp", t.as_str()),
            ("webhook-signature", sig.as_str()),
        ],
        body,
    );
    assert_eq!(a.status, 200, "{}", a.body);
    let row = http.run("get users select email");
    assert_eq!(column(&row, "email"), ["a@example.com"]);
}

/// `statements`' row of `name` as `/query` answers it: each column by its
/// name, as JSON writes its value.
fn listed(http: &mut Http, text: &str, name: &str) -> Vec<(String, String)> {
    let body = http.run(text);
    let Ok(fennec_core::prelude::Value::List(rows)) = fennec_core::json::parse_json(&body) else {
        panic!("{body}");
    };
    let row = rows
        .iter()
        .find(|r| r.member("name") == Some(&fennec_core::prelude::Value::Text(name.into())))
        .unwrap_or_else(|| panic!("no {name} in {body}"));
    let fennec_core::prelude::Value::Object(members) = row else {
        panic!("{body}");
    };
    members
        .iter()
        .map(|(k, v)| (k.clone(), fennec_core::json::to_string(v)))
        .collect()
}

fn at<'a>(row: &'a [(String, String)], c: &str) -> &'a str {
    &row.iter()
        .find(|(k, _)| k == c)
        .unwrap_or_else(|| panic!("no {c} in {row:?}"))
        .1
}

/// What watches a file's server's hooks (`docs/design/named-statements.md`,
/// *Watching hooks*): `statements`, `describe statement` and `GET
/// /_schema` show each webhook consumer's hook and whether the hooks file
/// arms it, a description of them read back as a plan of nothing;
/// `/_stats/statements` counts each statement an event ran as the shape
/// `hook <name>`, an error where it refused the event; and an event past
/// `--slow-ms` writes the slow line's `hook` -- the hook, each statement,
/// its version and rows, never the event's key or its body.
#[test]
fn what_watches_a_hook_lists_counts_logs_and_describes_it() {
    let (server, _) = serve("watched", &["--slow-ms", "0"]);
    let mut http = server.http().with_token(ROOT);
    // A statement taking a hook the hooks file does not name: unarmed.
    http.run(
        "create statement stray($id text from event.id) on hook nowhere as insert orders {ref: \
         $id}",
    );
    let row = listed(&mut http, "statements", "stripe_paid");
    assert_eq!(at(&row, "hook"), "\"stripe\"");
    assert_eq!(at(&row, "armed"), "true");
    let row = listed(&mut http, "statements", "stray");
    assert_eq!(at(&row, "hook"), "\"nowhere\"");
    assert_eq!(at(&row, "armed"), "false");
    let row = listed(&mut http, "describe statement stripe_paid", "stripe_paid");
    assert_eq!(at(&row, "armed"), "true");
    assert_eq!(
        at(&row, "condition"),
        "\"event.type = 'payment_intent.succeeded' and event.livemode = true\""
    );
    assert!(
        at(&row, "signature").contains("$amount int from event.data.object.amount_received"),
        "{row:?}"
    );

    // The schema to the server's token, read back as a plan of nothing in
    // either form.
    let schema = http.ask("GET", "/_schema", "");
    assert_eq!(schema.status, 200, "{}", schema.body);
    assert!(
        schema
            .body
            .contains(r#""hooks":[{"name":"stray","hook":"nowhere","#),
        "{}",
        schema.body
    );
    assert!(
        schema
            .body
            .contains(r#"{"name":"stripe_paid","hook":"stripe","text":"#)
            && schema.body.contains(r#"","armed":true}]"#),
        "{}",
        schema.body
    );
    assert!(!schema.body.contains(STRIPE_SECRET), "{}", schema.body);
    let fennecql = http.ask("GET", "/_schema?as=fennecql", "");
    assert!(
        fennecql.body.contains("on hook stripe") && fennecql.body.contains("on hook nowhere"),
        "{}",
        fennecql.body
    );
    for described in [&schema.body, &fennecql.body] {
        let plan = http.ask("POST", "/_schema/plan", described);
        assert_eq!(plan.status, 200, "{}", plan.body);
        assert!(
            plan.body.contains(r#""statements":[]"#) && plan.body.contains(r#""refusals":[]"#),
            "{}",
            plan.body
        );
    }
    // A description claiming another hook than its text's is refused.
    let claimed = schema
        .body
        .replace(r#""hook":"stripe""#, r#""hook":"github""#);
    let refused = http.ask("POST", "/_schema/plan", &claimed);
    assert_eq!(refused.status, 400, "{}", refused.body);
    assert!(
        refused.body.contains("takes `stripe`'s events"),
        "{}",
        refused.body
    );

    // Taken, then refused by its guard: two calls of `hook stripe_paid`,
    // one an error, its rows the one it set.
    let a = stripe(
        &server,
        "stripe",
        &paid("evt_w1", "pi_w1", "o-1", 2000, "eur"),
    );
    assert_eq!(a.status, 200, "{}", a.body);
    let b = stripe(&server, "stripe", &paid("evt_w2", "pi_w2", "o-2", 1, "usd"));
    assert_eq!(b.status, 412, "{}", b.body);
    let stats = http.ask("GET", "/_stats/statements", "");
    let v = fennec_core::json::parse_json(&stats.body).unwrap();
    let Some(fennec_core::prelude::Value::List(shapes)) = v.member("statements") else {
        panic!("{}", stats.body);
    };
    let shape = shapes
        .iter()
        .find(|s| {
            s.member("query")
                == Some(&fennec_core::prelude::Value::Text(
                    "hook stripe_paid".into(),
                ))
        })
        .unwrap_or_else(|| panic!("no `hook stripe_paid` in {}", stats.body));
    let n = |k: &str| fennec_core::json::to_string(shape.member(k).unwrap());
    assert_eq!(
        (n("calls"), n("errors"), n("rows")),
        ("2".into(), "1".into(), "1".into())
    );
    assert!(
        stats.body.contains(r#""query":"POST /_hooks/stripe""#),
        "the request's own shape: {}",
        stats.body
    );
    assert!(
        !stats.body.contains("hook stray"),
        "it never ran: {}",
        stats.body
    );

    // The slow line: the hook and its statement, never the event's key.
    assert!(server.logged(
        r#""hook":["stripe",[["stripe_paid",["#,
        Duration::from_secs(10)
    ));
    let (_, log) = server.terminate();
    let slow: Vec<&str> = log
        .lines()
        .filter(|l| l.contains(r#""event":"slow""#) && l.contains(r#""hook":["#))
        .collect();
    assert_eq!(slow.len(), 2, "{log}");
    for l in &slow {
        assert!(l.contains(r#""statement":"POST /_hooks/stripe""#), "{l}");
        assert!(!l.contains("evt_w") && !l.contains("pi_w"), "{l}");
    }
    assert!(slow[0].contains(r#"],1]]]"#), "{}", slow[0]);
    assert!(slow[1].contains(r#"],0]]]"#), "{}", slow[1]);
}

/// A hook's secret shorter than 32 bytes -- GitHub's, which a person
/// chooses; Stripe's test fixtures here -- is taken, and warned of: at the
/// start where `--http` is past loopback, naming the hook and never the
/// secret, a `standard` one of 24 bytes of key, 38 as its sender shows it,
/// not named; on loopback once a request comes through a proxy, beside a
/// short token.
#[test]
fn a_short_secret_is_warned_of_and_taken() {
    const PAST: &str = "is shorter than 32 bytes, and --http is past loopback";
    let path = tmp("short-secret", "data.fennec");
    let hooks = hooks_file("short-secret", "");
    let long = "t".repeat(32);
    // Past loopback, here an address of the documentation's no machine
    // holds: the start goes on past the warning to its listener, which the
    // system refuses -- or binds, unreached, where it binds addresses it
    // does not hold.
    let args = [
        "--file",
        path.to_str().unwrap(),
        "--hooks",
        &hooks,
        "--http",
        "192.0.2.1:0",
        "--http-token",
        &long,
    ];
    let log = match try_start(&args) {
        Ok(server) => server.log.lock().unwrap().clone(),
        Err(log) => log,
    };
    for hook in ["stripe", "stripe_test", "github"] {
        assert!(
            log.contains(&format!("warning: hook `{hook}`'s secret {PAST}")),
            "{hook}: {log}"
        );
    }
    assert!(!log.contains("hook `standard`'s secret"), "{log}");
    assert!(!log.contains(GITHUB_SECRET), "a secret in the log: {log}");

    // On loopback, nothing said at the start; a request through a proxy
    // names the short ones, the server's token among them.
    let (mut server, _) = serve("short-secret-proxied", &[]);
    let mut http = server.http().with_token(ROOT);
    let through = http.ask_with("GET", "/_schema", "", &[("X-Forwarded-For", "203.0.113.9")]);
    assert_eq!(through.status, 200, "{}", through.body);
    ask_to_stop(&mut server.child);
    let (_, log) = server
        .exited(Duration::from_secs(30))
        .expect("the server went on");
    assert!(!log.contains(PAST), "{log}");
    let line = (log.lines())
        .find(|l| l.contains("warning: a request came through a proxy"))
        .unwrap_or_else(|| panic!("{log}"));
    assert!(
        line.contains("--http-token (FENNEC_HTTP_TOKEN), hook `stripe`'s secret")
            && line.contains("hook `github`'s secret are shorter than 32 bytes")
            && !line.contains("`standard`"),
        "{line}"
    );
}

/// A tenant's secret shorter than 32 bytes, set through the node's `PUT`
/// of one hook or of its whole set (a router copying it onto a copy), is
/// taken and said in the node's log, naming the tenant and the hook and
/// never the secret; one of 32 bytes is not.
#[test]
fn a_tenants_short_secret_is_said_as_it_is_set() {
    let dir = tmp("short-tenant-secret", "node");
    std::fs::create_dir_all(&dir).unwrap();
    let mut server = start(&["--dir", dir.to_str().unwrap(), "--admin-token", "adm"]);
    let mut admin = server.http().with_token("adm");
    assert_eq!(admin.ask("PUT", "/_admin/tenants/acme", "").status, 201);
    let hook = |secret: &str| format!(r#"{{"scheme":"github","secrets":["{secret}"]}}"#);
    let long = "g".repeat(32);
    for (name, secret) in [("chosen", GITHUB_SECRET), ("made", long.as_str())] {
        let set = admin.ask(
            "PUT",
            &format!("/_admin/tenants/acme/hooks/{name}"),
            &hook(secret),
        );
        assert_eq!(set.status, 200, "{name}: {}", set.body);
    }
    let whole = format!(
        r#"{{"version":"00000000000000a1","hooks":{{"copied":{{"scheme":"github","secrets":["{GITHUB_SECRET}"],"set":1}}}}}}"#
    );
    let set = admin.ask("PUT", "/_admin/tenants/acme/hook-secrets", &whole);
    assert_eq!(set.status, 200, "{}", set.body);
    ask_to_stop(&mut server.child);
    let (_, log) = server
        .exited(Duration::from_secs(30))
        .expect("the server went on");
    for name in ["chosen", "copied"] {
        assert!(
            log.contains(&format!(
                "warning: tenant `acme`'s hook `{name}` was set with a secret shorter than 32 bytes"
            )),
            "{name}: {log}"
        );
    }
    assert!(!log.contains("hook `made` was set"), "{log}");
    assert!(!log.contains(GITHUB_SECRET), "a secret in the log: {log}");
}
