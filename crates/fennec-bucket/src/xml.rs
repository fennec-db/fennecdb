//! The XML a store answers with, read for the few elements the client
//! needs: a listing's keys and sizes and where its next page starts, an
//! upload's id, an uploads listing, and an error's `<Code>` and `<Message>`
//! -- never more of an error (an AWS `SignatureDoesNotMatch` echoes the
//! string it signed and its canonical request, which carry the session
//! token's header). A parser of untrusted bytes (the `bucket_xml` fuzz
//! target), held to [`MAX_PAGE`] bytes and [`MAX_ENTRIES`] entries a page,
//! each key to [`MAX_KEY`] bytes, inside the prefix asked and after the key
//! before it.
//!
//! Elements are found by their tags, as S3's answers write them: no
//! attributes, no namespaces but the root's, text escaped with XML's five
//! entities and character references, and nothing nested in the elements
//! read. Anything else is refused or passed over, never guessed at.

#![deny(clippy::arithmetic_side_effects)]

use std::io;

/// The most an XML answer may hold.
pub const MAX_PAGE: usize = 4 << 20;
/// The most entries a page may hold: S3 sends 1 000 at the most.
pub const MAX_ENTRIES: usize = 1000;
/// The longest key: S3's own limit.
pub const MAX_KEY: usize = 1024;
/// The longest text kept of an error's code or message.
const MAX_WORDS: usize = 512;

fn bad(what: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what.into())
}

/// Where `needle` first is in `hay` at or after `from`.
fn find(hay: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    let rest = hay.get(from..)?;
    let at = rest.windows(needle.len()).position(|w| w == needle)?;
    // `from + at` is a place inside `hay`, a slice: below `isize::MAX`.
    #[allow(clippy::arithmetic_side_effects)]
    Some(from + at)
}

/// The text of the first `<name>...</name>` at or after `from`, and the
/// place after its end tag.
fn element<'a>(x: &'a [u8], from: usize, name: &str) -> Option<(&'a [u8], usize)> {
    let mut open = Vec::with_capacity(name.len().saturating_add(3));
    open.push(b'<');
    open.extend_from_slice(name.as_bytes());
    open.push(b'>');
    let start = find(x, from, &open)?;
    // Places inside `x`, past a tag found in it: below `isize::MAX`.
    #[allow(clippy::arithmetic_side_effects)]
    let text = start + open.len();
    open.insert(1, b'/');
    let end = find(x, text, &open)?;
    #[allow(clippy::arithmetic_side_effects)]
    let after = end + open.len();
    Some((&x[text..end], after))
}

/// XML text unescaped: `&amp;`, `&lt;`, `&gt;`, `&quot;`, `&apos;` and
/// character references, their digits XML's alone; a `<`, an `&` that
/// starts none of those, or bytes that are no UTF-8 refused. Rust's
/// integer readers take a sign, so `&#+65;` and `&#x+41;` -- no reference
/// XML writes -- were each read as an `A`: the digits are held first.
pub fn unescape(t: &[u8]) -> io::Result<String> {
    let refused = || bad("the store's XML holds text that does not read");
    let mut out = Vec::with_capacity(t.len());
    let mut i = 0usize;
    while let Some(&b) = t.get(i) {
        match b {
            b'<' => return Err(refused()),
            b'&' => {
                let rest = &t[i..];
                let Some(semi) = rest.iter().take(12).position(|c| *c == b';') else {
                    return Err(refused());
                };
                let name = &rest[1..semi];
                match name {
                    b"amp" => out.push(b'&'),
                    b"lt" => out.push(b'<'),
                    b"gt" => out.push(b'>'),
                    b"quot" => out.push(b'"'),
                    b"apos" => out.push(b'\''),
                    _ => {
                        let code = match name {
                            [b'#', b'x' | b'X', hex @ ..]
                                if !hex.is_empty() && hex.iter().all(u8::is_ascii_hexdigit) =>
                            {
                                u32::from_str_radix(
                                    std::str::from_utf8(hex).map_err(|_| refused())?,
                                    16,
                                )
                                .ok()
                            }
                            [b'#', dec @ ..]
                                if !dec.is_empty() && dec.iter().all(u8::is_ascii_digit) =>
                            {
                                std::str::from_utf8(dec)
                                    .map_err(|_| refused())?
                                    .parse::<u32>()
                                    .ok()
                            }
                            _ => None,
                        };
                        let c = code
                            .and_then(char::from_u32)
                            .filter(|c| *c != '\0')
                            .ok_or_else(refused)?;
                        let mut b4 = [0u8; 4];
                        out.extend_from_slice(c.encode_utf8(&mut b4).as_bytes());
                    }
                }
                // `semi` is a place inside `rest`, which starts at `i`:
                // within `t`.
                #[allow(clippy::arithmetic_side_effects)]
                {
                    i += semi + 1;
                }
            }
            _ => {
                out.push(b);
                // `i` is a place inside `t`: below `isize::MAX`.
                #[allow(clippy::arithmetic_side_effects)]
                {
                    i += 1;
                }
            }
        }
    }
    String::from_utf8(out).map_err(|_| refused())
}

/// The digits of a size.
fn size(t: &[u8]) -> Option<u64> {
    let t = t.trim_ascii();
    if t.is_empty() || t.len() > 20 {
        return None;
    }
    t.iter().try_fold(0u64, |v, &c| {
        let d = (c as char).to_digit(10)?;
        v.checked_mul(10)?.checked_add(u64::from(d))
    })
}

/// `<IsTruncated>`: `true` or `false`, and nothing else.
fn truncated(x: &[u8]) -> io::Result<bool> {
    match element(x, 0, "IsTruncated").map(|(t, _)| t.trim_ascii()) {
        Some(b"true") => Ok(true),
        Some(b"false") | None => Ok(false),
        Some(_) => Err(bad(
            "the store's listing says neither true nor false of its end",
        )),
    }
}

/// An error's code and message, each cut to [`MAX_WORDS`] characters, as
/// `<Error>` holds them: what an error answer is reduced to, nothing else
/// of it read. `None` where the body holds no `<Error>` with a code.
pub fn error(body: &[u8]) -> Option<(String, String)> {
    let (e, _) = element(body, 0, "Error")?;
    let cut = |t: &[u8]| -> Option<String> {
        let s = unescape(t).ok()?;
        Some(s.chars().take(MAX_WORDS).collect())
    };
    let code = cut(element(e, 0, "Code")?.0)?;
    if code.is_empty() || !code.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.') {
        return None;
    }
    let message = element(e, 0, "Message")
        .and_then(|(t, _)| cut(t))
        .unwrap_or_default();
    Some((code, message))
}

/// A page of ListObjectsV2.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Page {
    /// Each key, whole, and its size.
    pub keys: Vec<(String, u64)>,
    /// Where the next page starts, when there is one.
    pub next: Option<String>,
}

/// A page of ListObjectsV2 under `prefix`, its keys after `after`: each key
/// strictly after the one before it, inside the prefix, at most
/// [`MAX_KEY`] bytes, the page at most [`MAX_ENTRIES`] of them; a page that
/// says it is cut short names where the next starts.
///
/// After means by the keys' bytes, S3's order. R2 lists a key that is a
/// proper prefix of another after it where the longer one's next byte is
/// at or below `9` (`fennec_http::objects::Order`, measured 14 December
/// 2026), and that listing is refused here, never taken in R2's order: a
/// line writes no key that begins another (`bucket_line::names`), so R2's
/// listing of a line is in byte order, and one that is not holds an object
/// no line wrote -- a user's own under the line's prefix, which the docs
/// say a line does not take.
pub fn list_page(body: &[u8], prefix: &str, after: &str) -> io::Result<Page> {
    if body.len() > MAX_PAGE {
        return Err(bad(format!("the store's listing is past {MAX_PAGE} bytes")));
    }
    if element(body, 0, "Error").is_some() || find(body, 0, b"<ListBucketResult").is_none() {
        return Err(bad("the store's answer to a listing is no listing"));
    }
    let mut page = Page::default();
    let mut at = 0usize;
    while let Some((c, next)) = element(body, at, "Contents") {
        at = next;
        if page.keys.len() >= MAX_ENTRIES {
            return Err(bad(format!(
                "the store's listing has more than {MAX_ENTRIES} keys a page"
            )));
        }
        let key = match element(c, 0, "Key") {
            Some((k, _)) => unescape(k)?,
            None => return Err(bad("the store's listing has an object with no key")),
        };
        if key.len() > MAX_KEY || !key.starts_with(prefix) {
            return Err(bad(format!(
                "the store's listing has a key outside {prefix:?}, or past {MAX_KEY} bytes"
            )));
        }
        let before = page.keys.last().map_or(after, |(k, _)| k.as_str());
        if key.as_str() <= before {
            return Err(bad("the store's listing is out of order"));
        }
        let Some(n) = element(c, 0, "Size").and_then(|(s, _)| size(s)) else {
            return Err(bad("the store's listing has an object with no size"));
        };
        page.keys.push((key, n));
    }
    if truncated(body)? {
        let Some((t, _)) = element(body, 0, "NextContinuationToken") else {
            return Err(bad(
                "the store's listing is cut short and says nowhere to go on",
            ));
        };
        let t = unescape(t)?;
        if t.is_empty() || t.len() > MAX_KEY {
            return Err(bad(
                "the store's listing is cut short and says nowhere to go on",
            ));
        }
        page.next = Some(t);
    }
    Ok(page)
}

/// The `<UploadId>` of an answer to CreateMultipartUpload.
pub fn upload_id(body: &[u8]) -> io::Result<String> {
    match element(body, 0, "UploadId") {
        Some((t, _)) => {
            let id = unescape(t)?;
            if id.is_empty() || id.len() > MAX_KEY {
                return Err(bad("the store named an upload of no id"));
            }
            Ok(id)
        }
        None => Err(bad("the store named no upload")),
    }
}

/// What a `200` to CompleteMultipartUpload says: done, or an `<Error>`'s
/// code and message -- AWS may answer `200` once it has begun and put the
/// error in the body. Neither is refused.
pub fn completed(body: &[u8]) -> io::Result<Result<(), (String, String)>> {
    if body.len() > MAX_PAGE {
        return Err(bad(format!("the store's answer is past {MAX_PAGE} bytes")));
    }
    if let Some(e) = error(body) {
        return Ok(Err(e));
    }
    if find(body, 0, b"<CompleteMultipartUploadResult").is_none() {
        return Err(bad(
            "the store's answer to a completed upload says neither done nor an error",
        ));
    }
    Ok(Ok(()))
}

/// A page of ListMultipartUploads.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Uploads {
    /// Each upload's key, whole, and its id.
    pub uploads: Vec<(String, String)>,
    /// Where the next page starts -- its key marker and upload id marker --
    /// when there is one.
    pub next: Option<(String, String)>,
}

/// A page of ListMultipartUploads under `prefix`: each upload's key inside
/// it and at most [`MAX_KEY`] bytes, its id too, the page at most
/// [`MAX_ENTRIES`] of them.
pub fn uploads_page(body: &[u8], prefix: &str) -> io::Result<Uploads> {
    if body.len() > MAX_PAGE {
        return Err(bad(format!("the store's listing is past {MAX_PAGE} bytes")));
    }
    if element(body, 0, "Error").is_some()
        || find(body, 0, b"<ListMultipartUploadsResult").is_none()
    {
        return Err(bad(
            "the store's answer to a listing of uploads is no listing",
        ));
    }
    let mut page = Uploads::default();
    let mut at = 0usize;
    while let Some((u, next)) = element(body, at, "Upload") {
        at = next;
        if page.uploads.len() >= MAX_ENTRIES {
            return Err(bad(format!(
                "the store's listing has more than {MAX_ENTRIES} uploads a page"
            )));
        }
        let (Some((k, _)), Some((id, _))) = (element(u, 0, "Key"), element(u, 0, "UploadId"))
        else {
            return Err(bad("the store's listing has an upload with no key or id"));
        };
        let (key, id) = (unescape(k)?, unescape(id)?);
        if key.len() > MAX_KEY || !key.starts_with(prefix) || id.is_empty() || id.len() > MAX_KEY {
            return Err(bad(format!(
                "the store's listing has an upload outside {prefix:?}, or past {MAX_KEY} bytes"
            )));
        }
        page.uploads.push((key, id));
    }
    if truncated(body)? {
        let marker = |name| -> io::Result<String> {
            let t = element(body, 0, name)
                .map(|(t, _)| unescape(t))
                .transpose()?
                .unwrap_or_default();
            if t.len() > MAX_KEY {
                return Err(bad(
                    "the store's listing is cut short and says nowhere to go on",
                ));
            }
            Ok(t)
        };
        let (key, id) = (marker("NextKeyMarker")?, marker("NextUploadIdMarker")?);
        if key.is_empty() {
            return Err(bad(
                "the store's listing is cut short and says nowhere to go on",
            ));
        }
        page.next = Some((key, id));
    }
    Ok(page)
}

/// `s` with XML's special characters escaped, for a body the client
/// writes (an ETag in CompleteMultipartUpload).
pub fn escape(out: &mut String, s: &str) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><Name>b</Name><Prefix>p/</Prefix>
<KeyCount>2</KeyCount><MaxKeys>2</MaxKeys><IsTruncated>true</IsTruncated>
<Contents><Key>p/a&amp;b</Key><LastModified>2026-12-13T00:00:00.000Z</LastModified><ETag>&quot;x&quot;</ETag><Size>3</Size></Contents>
<Contents><Key>p/c&#x20;d&#65;</Key><Size> 18446744073709551615 </Size></Contents>
<NextContinuationToken>t&lt;1</NextContinuationToken></ListBucketResult>"#;

    #[test]
    fn a_listing_is_read_to_its_keys_sizes_and_next_page() {
        let p = list_page(LIST.as_bytes(), "p/", "").unwrap();
        assert_eq!(
            p.keys,
            vec![("p/a&b".to_string(), 3), ("p/c dA".to_string(), u64::MAX)]
        );
        assert_eq!(p.next.as_deref(), Some("t<1"));
        let end = LIST.replace("<IsTruncated>true", "<IsTruncated>false");
        assert_eq!(list_page(end.as_bytes(), "p/", "").unwrap().next, None);
    }

    #[test]
    fn a_hostile_listing_is_refused() {
        for (bad, prefix, after) in [
            (LIST.replace("p/c", "p/0"), "p/", ""),
            (LIST.replace("p/a", "q/a"), "p/", ""),
            (LIST.to_string(), "p/", "p/b"),
            (LIST.to_string(), "p/", "p/a&b"),
            (LIST.replace("<Size>3", "<Size>-3"), "p/", ""),
            (
                LIST.replace("<Size> 18446744073709551615", "<Size>18446744073709551616"),
                "p/",
                "",
            ),
            (
                LIST.replace("<NextContinuationToken>t&lt;1</NextContinuationToken>", ""),
                "p/",
                "",
            ),
            (
                LIST.replace("<IsTruncated>true", "<IsTruncated>yes"),
                "p/",
                "",
            ),
            (LIST.replace("&amp;b", "&bogus;b"), "p/", ""),
            (LIST.replace("&amp;b", "&#0;b"), "p/", ""),
            // A sign is no digit XML writes in a reference.
            (LIST.replace("&amp;b", "&#+65;b"), "p/", ""),
            (LIST.replace("&amp;b", "&#x+41;b"), "p/", ""),
            (
                LIST.replace("p/a&amp;b", &format!("p/{}", "a".repeat(MAX_KEY))),
                "p/",
                "",
            ),
            (LIST.replace("ListBucketResult", "Other"), "p/", ""),
            (
                "<Error><Code>AccessDenied</Code></Error>".to_string(),
                "",
                "",
            ),
        ] {
            assert!(
                list_page(bad.as_bytes(), prefix, after).is_err(),
                "{bad} after {after:?}"
            );
        }
        let many = format!(
            "<ListBucketResult>{}</ListBucketResult>",
            (0..=MAX_ENTRIES)
                .map(|i| format!("<Contents><Key>{i:05}</Key><Size>1</Size></Contents>"))
                .collect::<String>()
        );
        assert!(list_page(many.as_bytes(), "", "").is_err());
        assert!(list_page(&vec![b' '; MAX_PAGE + 1], "", "").is_err());
    }

    #[test]
    fn an_error_is_its_code_and_message_alone() {
        let body = b"<?xml version=\"1.0\"?><Error><Code>SignatureDoesNotMatch</Code>\
            <Message>The request signature we calculated does not match</Message>\
            <StringToSign>x-amz-security-token:SECRET</StringToSign>\
            <CanonicalRequest>SECRET</CanonicalRequest></Error>";
        let (code, message) = error(body).unwrap();
        assert_eq!(code, "SignatureDoesNotMatch");
        assert_eq!(
            message,
            "The request signature we calculated does not match"
        );
        assert_eq!(error(b"<Error><Message>m</Message></Error>"), None);
        assert_eq!(error(b"<Error><Code>a b</Code></Error>"), None);
        let long = format!(
            "<Error><Code>X</Code><Message>{}</Message></Error>",
            "m".repeat(2000)
        );
        assert_eq!(error(long.as_bytes()).unwrap().1.len(), MAX_WORDS);
    }

    #[test]
    fn an_upload_and_its_completion_are_read() {
        assert_eq!(
            upload_id(b"<InitiateMultipartUploadResult><UploadId>a&amp;b</UploadId></InitiateMultipartUploadResult>").unwrap(),
            "a&b"
        );
        assert!(upload_id(b"<UploadId></UploadId>").is_err());
        assert_eq!(
            completed(
                b"<CompleteMultipartUploadResult><ETag>x</ETag></CompleteMultipartUploadResult>"
            )
            .unwrap(),
            Ok(())
        );
        assert_eq!(
            completed(b"\n\n  <Error><Code>InternalError</Code><Message>m</Message></Error>")
                .unwrap(),
            Err(("InternalError".into(), "m".into()))
        );
        assert!(completed(b"   ").is_err());
        let ups = uploads_page(
            b"<ListMultipartUploadsResult><IsTruncated>true</IsTruncated><NextKeyMarker>p/b</NextKeyMarker>\
              <NextUploadIdMarker>2</NextUploadIdMarker><Upload><Key>p/a</Key><UploadId>1</UploadId></Upload>\
              <Upload><Key>p/b</Key><UploadId>2</UploadId></Upload></ListMultipartUploadsResult>",
            "p/",
        )
        .unwrap();
        assert_eq!(
            ups.uploads,
            vec![("p/a".into(), "1".into()), ("p/b".into(), "2".into())]
        );
        assert_eq!(ups.next, Some(("p/b".into(), "2".into())));
        assert!(uploads_page(b"<ListMultipartUploadsResult><Upload><Key>q</Key><UploadId>1</UploadId></Upload></ListMultipartUploadsResult>", "p/").is_err());
    }

    #[test]
    fn text_written_is_read_back() {
        let mut s = String::new();
        escape(&mut s, "\"a\"&<b>");
        assert_eq!(unescape(s.as_bytes()).unwrap(), "\"a\"&<b>");
    }

    /// A reference is `&#` and decimal digits or `&#x` and hex digits,
    /// nothing else: a sign, a space or a CDATA section is refused, never
    /// read as text. Mutation: the digits not held, `&#+65;` reads `A`.
    #[test]
    fn a_reference_is_its_digits_alone() {
        for (ok, text) in [("A\u{1F98A}", "&#65;&#x1f98A;"), ("\t", "&#x0009;")] {
            assert_eq!(unescape(text.as_bytes()).unwrap(), ok, "{text}");
        }
        for bad in [
            "&#+65;",
            "&#x+41;",
            "&#-1;",
            "&# 65;",
            "&#x 41;",
            "&#65 ;",
            "&#xx41;",
            "<![CDATA[a]]>",
            "&#x110000;",
        ] {
            assert!(unescape(bad.as_bytes()).is_err(), "{bad}");
        }
    }
}
