//! Declared application metadata, single byte ranges and checksums for a bounded
//! object. No raw header, cookie, status text or framing reaches a worker.
use super::{ActionError, sdk};
use crate::identity::hash;
use data_encoding::HEXLOWER;
use std::collections::{BTreeMap, BTreeSet};

fn public_name(s: &str) -> bool {
    application_name(s, false)
}

fn application_name(s: &str, echo: bool) -> bool {
    // Keep a separate namespace for application metadata. Browser,
    // forwarding, host and identity fields are never extensible.
    let lower = s.to_ascii_lowercase();
    if !lower.starts_with("x-")
        || s.len() > 64
        || !s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return false;
    }
    let mut parts = lower.split('-').skip(1);
    let Some(ns) = parts.next() else { return false };
    if ns.is_empty()
        || matches!(
            ns,
            "accel"
                | "cache"
                | "content"
                | "cors"
                | "csrf"
                | "envoy"
                | "forwarded"
                | "frame"
                | "host"
                | "http"
                | "method"
                | "original"
                | "proxy"
                | "real"
                | "request"
                | "rewrite"
                | "sendfile"
                | "vibeshine"
                | "web"
                | "xss"
        )
    {
        return false;
    }
    // A correlation suffix is safe only on the host's query echo. Incoming
    // nonces and provider-supplied values still use the full deny list.
    let checked = if echo {
        lower.strip_suffix("-nonce").unwrap_or(&lower)
    } else {
        &lower
    };
    parts.clone().next().is_some()
        && !parts.any(str::is_empty)
        && ![
            "auth",
            "bearer",
            "challenge",
            "cookie",
            "cert",
            "credential",
            "csrf",
            "key",
            "nonce",
            "otp",
            "pass",
            "pin",
            "secret",
            "session",
            "token",
        ]
        .iter()
        .any(|v| checked.contains(v))
}

fn choice_value(value: &[u8]) -> bool {
    (1..=64).contains(&value.len())
        && value
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || b"._-+/;=".contains(b))
}

pub(crate) fn valid(spec: &sdk::ObjectHeaders, source: &sdk::Source) -> bool {
    use sdk::Source;
    let write = matches!(
        source,
        Source::Post(_) | Source::Put(_) | Source::Patch(_) | Source::Delete(_)
    );
    let names = |numbers: &[String], digest: &Option<String>, input: bool| {
        let mut seen = BTreeSet::new();
        if !numbers.iter().all(|name| {
            (public_name(name) || (input && write && name.eq_ignore_ascii_case("If-Match")))
                && seen.insert(name.to_ascii_lowercase())
        }) {
            return false;
        }
        if input {
            for (name, values) in &spec.request_choices {
                if !write
                    || !public_name(name)
                    || !seen.insert(name.to_ascii_lowercase())
                    || !(1..=16).contains(&values.len())
                    || values
                        .iter()
                        .enumerate()
                        .any(|(i, v)| !choice_value(v.as_bytes()) || values[..i].contains(v))
                {
                    return false;
                }
            }
        } else if let Some(echo) = &spec.echo_query
            && (!matches!(source, Source::Get(_))
                || !application_name(&echo.header, true)
                || !seen.insert(echo.header.to_ascii_lowercase()))
        {
            return false;
        }
        seen.len() <= 8
            && digest
                .as_ref()
                .is_none_or(|name| public_name(name) && seen.insert(name.to_ascii_lowercase()))
    };
    (!spec.byte_ranges || matches!(source, Source::Get(_)))
        && names(&spec.request_numbers, &spec.verify_sha256, true)
        && names(&spec.response_numbers, &spec.send_sha256, false)
}

fn number(raw: &[u8]) -> Option<u64> {
    if !raw.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(raw).ok()?.parse().ok()
}

// A write can opt into exactly one strong decimal tag. Preserve the
// identity of the opaque tag by rejecting non-canonical leading zeros.
fn revision(raw: &[u8]) -> Option<u64> {
    let digits = raw.strip_prefix(b"\"")?.strip_suffix(b"\"")?;
    if digits.len() > 1 && digits[0] == b'0' {
        return None;
    }
    number(digits)
}

fn parse_range(raw: &[u8]) -> Option<sdk::ByteRange> {
    use sdk::ByteRange;
    let (unit, bounds) = std::str::from_utf8(raw).ok()?.split_once('=')?;
    if !unit.eq_ignore_ascii_case("bytes") {
        return None;
    }
    let (start, end) = bounds.split_once('-')?;
    if start.is_empty() {
        return number(end.as_bytes()).map(ByteRange::Suffix);
    }
    let first = number(start.as_bytes())?;
    let last = if end.is_empty() {
        None
    } else {
        Some(number(end.as_bytes())?)
    };
    last.is_none_or(|n| n >= first)
        .then_some(ByteRange::From { first, last })
}

enum Value {
    Range(sdk::ByteRange),
    Revision(u64),
    Public(Vec<u8>),
}

#[derive(Default)]
pub(crate) struct Received(BTreeMap<String, Option<Value>>);
impl Received {
    // Framing caps the entire block at 16 KiB and 64 fields. Keep only
    // bounded candidates until the authorized route selects the type.
    // A duplicate fails only a route that requested this field.
    pub(crate) fn parse(headers: &[httparse::Header<'_>]) -> Self {
        let mut values = BTreeMap::new();
        for h in headers {
            let value = match h.value {
                raw if h.name.eq_ignore_ascii_case("Range") => parse_range(raw).map(Value::Range),
                raw if h.name.eq_ignore_ascii_case("If-Match") => {
                    revision(raw).map(Value::Revision)
                }
                // The host has no representation validator until the callback
                // completes. Never pass a conditional range as unconditional.
                _ if h.name.eq_ignore_ascii_case("If-Range") => None,
                _ if !public_name(h.name) => continue,
                v if choice_value(v) => Some(Value::Public(v.to_vec())),
                _ => None,
            };
            values
                .entry(h.name.to_ascii_lowercase())
                .and_modify(|old| *old = None)
                .or_insert(value);
        }
        Self(values)
    }

    pub(super) fn range(
        &self,
        target: &sdk::Target,
    ) -> Result<Option<sdk::ByteRange>, ActionError> {
        if !matches!(target, sdk::Target::Object { headers: Some(spec), .. } if spec.byte_ranges)
            || self.0.contains_key("if-range")
        {
            return Ok(None);
        }
        match self.0.get("range") {
            None => Ok(None),
            Some(Some(Value::Range(range))) => Ok(Some(*range)),
            _ => Err(ActionError::BadRequest),
        }
    }

    pub(super) fn inputs(
        &self,
        target: &sdk::Target,
        body: &[u8],
    ) -> Result<BTreeMap<String, u64>, ActionError> {
        let sdk::Target::Object {
            headers: Some(spec),
            ..
        } = target
        else {
            return Ok(BTreeMap::new());
        };
        let get = |name: &str| {
            self.0
                .get(&name.to_ascii_lowercase())
                .and_then(Option::as_ref)
        };
        if let Some(name) = &spec.verify_sha256
            && !matches!(get(name), Some(Value::Public(v)) if v.len() == 64
                && v.eq_ignore_ascii_case(HEXLOWER.encode(&hash(&[body])).as_bytes()))
        {
            return Err(ActionError::BadRequest);
        }
        spec.request_numbers
            .iter()
            .map(|name| {
                let n = match get(name) {
                    Some(Value::Revision(n)) => Some(*n),
                    Some(Value::Public(v)) if v.len() <= 20 => number(v),
                    _ => None,
                };
                Ok((name.clone(), n.ok_or(ActionError::BadRequest)?))
            })
            .collect()
    }

    pub(super) fn choices(&self, target: &sdk::Target) -> Result<sdk::Fields, ActionError> {
        let mut matched = sdk::Fields::new();
        if let sdk::Target::Object {
            headers: Some(spec),
            ..
        } = target
        {
            for (name, options) in &spec.request_choices {
                let Some(value) = self.0.get(&name.to_ascii_lowercase()) else {
                    continue;
                };
                let Some(Value::Public(bytes)) = value else {
                    return Err(ActionError::BadRequest);
                };
                let choice = options
                    .iter()
                    .find(|v| v.as_bytes() == bytes)
                    .ok_or(ActionError::BadRequest)?;
                matched.insert(name.clone(), choice.clone());
            }
        }
        Ok(matched)
    }
}

/// HTTP serialization accepts only the result of this projection.
#[derive(Default)]
pub(crate) struct Extra(String);

impl Extra {
    pub(crate) fn text(&self) -> &str {
        &self.0
    }

    pub(crate) fn unsatisfied(length: u64) -> Self {
        Self(format!(
            "Accept-Ranges: bytes\r\nContent-Range: bytes */{length}\r\n"
        ))
    }

    pub(super) fn from_query(
        target: &sdk::Target,
        fields: &sdk::Fields,
    ) -> Result<Self, ActionError> {
        if let sdk::Target::Object {
            headers: Some(spec),
            ..
        } = target
            && let Some(echo) = &spec.echo_query
        {
            let value = fields
                .get(&echo.field)
                .filter(|v| {
                    (1..=64).contains(&v.len())
                        && v.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
                })
                .ok_or(ActionError::BadRequest)?;
            if !application_name(&echo.header, true) {
                return Err(ActionError::Unavailable);
            }
            return Ok(Self(format!("{}: {value}\r\n", echo.header)));
        }
        Ok(Self::default())
    }

    pub(super) fn project(
        self,
        spec: Option<&sdk::ObjectHeaders>,
        range: Option<sdk::ByteRange>,
        response: &sdk::Response,
    ) -> Result<Self, ActionError> {
        use std::fmt::Write;
        let mut lines = self.0;
        let enabled = spec.is_some_and(|s| s.byte_ranges);
        if enabled {
            lines.push_str("Accept-Ranges: bytes\r\n");
        }
        if let sdk::Success::Partial { length } = response.status {
            let bounds = range
                .and_then(|r| r.resolve(length))
                .ok_or(ActionError::Unavailable)?;
            let count = response.body.len() as u64;
            if !enabled
                || response.content != sdk::Content::Binary
                || count == 0
                || count > bounds.end - bounds.start
            {
                return Err(ActionError::Unavailable);
            }
            let first = bounds.start;
            let last = first + count - 1;
            write!(lines, "Content-Range: bytes {first}-{last}/{length}\r\n")
                .expect("string writer");
        }
        if !response.numbers.is_empty() {
            let allowed = spec.ok_or(ActionError::Unavailable)?;
            for (name, n) in &response.numbers {
                if !allowed.response_numbers.contains(name) || !public_name(name) {
                    return Err(ActionError::Unavailable);
                }
                write!(lines, "{name}: {n}\r\n").expect("string writer");
            }
        }
        if response.status != sdk::Success::NoContent
            && let Some(name) = spec.and_then(|s| s.send_sha256.as_deref())
        {
            if !public_name(name) {
                return Err(ActionError::Unavailable);
            }
            let digest = HEXLOWER.encode(&hash(&[&response.body]));
            write!(lines, "{name}: {digest}\r\n").expect("string writer");
        }
        Ok(Self(lines))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choice_declarations_are_finite_public_and_distinct_from_numeric_inputs() {
        let post = sdk::Source::Post("/sample".into());
        let name = "X-Sample-Status";
        let mut spec = sdk::ObjectHeaders::default();
        for options in [
            vec![],
            vec![""],
            vec!["a", "a"],
            vec!["x\r\n"],
            vec!["a b"],
            vec!["a"; 17],
        ] {
            spec.request_choices
                .insert(name.into(), options.into_iter().map(String::from).collect());
            assert!(!valid(&spec, &post));
        }
        spec.request_choices
            .insert(name.into(), vec!["image/png".into(), "42".into()]);
        assert!(valid(&spec, &post));
        assert!(!valid(&spec, &sdk::Source::Get("/sample".into())));
        spec.request_numbers.push(name.to_ascii_lowercase());
        assert!(!valid(&spec, &post));
        spec.request_numbers.clear();
        spec.verify_sha256 = Some(name.to_ascii_uppercase());
        assert!(!valid(&spec, &post));
        spec.verify_sha256 = None;
        for invalid in [
            "X-Sample-Nonce",
            "X-Sample-Key",
            "X-Host-Info",
            "Content-Type",
            "If-Match",
        ] {
            spec.request_choices
                .insert(invalid.into(), vec!["yes".into()]);
            assert!(!valid(&spec, &post));
            spec.request_choices.remove(invalid);
        }
        let target = sdk::Target::Object {
            headers: Some(Box::new(spec)),
            max_reply: 8,
        };
        let received = Received::parse(&[httparse::Header { name, value: b"42" }]);
        assert_eq!(received.choices(&target).ok().unwrap()[name], "42");
        assert!(received.inputs(&target, &[]).ok().unwrap().is_empty());
        assert!(
            received
                .choices(&sdk::Target::Handler)
                .ok()
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn query_echo_reserves_one_public_output_that_the_provider_cannot_replace() {
        let get = sdk::Source::Get("/sample".into());
        let spec_for = |name: &str| sdk::ObjectHeaders {
            echo_query: Some(sdk::QueryEcho {
                field: "id".into(),
                header: name.into(),
            }),
            ..Default::default()
        };
        for invalid in [
            "Set-Cookie",
            "X-Accel-Redirect",
            "X-Sample-Nonce-Id",
            "X-Sample-Secret-Nonce",
            "X-Sample-Id\r\nOther",
            "X-Sample--Nonce",
            "X-Vibeshine-Audit",
        ] {
            assert!(!valid(&spec_for(invalid), &get), "{invalid:?}");
        }
        let mut spec = spec_for("X-Sample-Id");
        assert!(valid(&spec, &get));
        assert!(!valid(&spec, &sdk::Source::Post("/sample".into())));
        spec.send_sha256 = Some("x-sample-id".into());
        assert!(!valid(&spec, &get));
        spec.send_sha256 = None;
        spec.response_numbers.push("x-sample-id".into());
        assert!(!valid(&spec, &get));
        let mut spec = spec_for("X-Sample-Nonce");
        assert!(valid(&spec, &get));
        let mut forged = sdk::Response::text("abc");
        forged.numbers.insert("X-Sample-Nonce".into(), 42);
        assert!(
            Extra::default()
                .project(Some(&spec), None, &forged)
                .is_err()
        );
        spec.echo_query = None;
        spec.response_numbers.push("X-Sample-Nonce".into());
        assert!(!valid(&spec, &get));
    }

    #[test]
    fn partial_replies_are_bound_to_one_requested_range_on_an_opted_in_get() {
        let spec = sdk::ObjectHeaders {
            byte_ranges: true,
            ..Default::default()
        };
        let target = sdk::Target::Object {
            max_reply: 8,
            headers: Some(Box::new(spec.clone())),
        };
        let header = httparse::Header {
            name: "Range",
            value: b"bytes=5-8",
        };
        let ordinary = Received::parse(&[header]);
        let range = ordinary.range(&target).ok().flatten().unwrap();
        assert_eq!(range.resolve(7), Some(5..7));
        assert_eq!(range.resolve(5), None);
        assert!(matches!(ordinary.range(&sdk::Target::Handler), Ok(None)));
        let conditional = Received::parse(&[
            header,
            httparse::Header {
                name: "If-Range",
                value: b"hidden",
            },
        ]);
        assert!(matches!(conditional.range(&target), Ok(None)));
        let mut reply = sdk::Response::new(sdk::Content::Binary, [1_u8; 3]);
        reply.status = sdk::Success::Partial { length: 7 };
        assert!(
            Extra::default()
                .project(Some(&spec), Some(range), &reply)
                .is_err()
        );
        reply.body.clear();
        assert!(
            Extra::default()
                .project(Some(&spec), Some(range), &reply)
                .is_err()
        );
        reply.body.push(1);
        assert!(Extra::default().project(Some(&spec), None, &reply).is_err());
        assert!(Extra::default().project(None, Some(range), &reply).is_err());
        assert!(
            Extra::default()
                .project(Some(&sdk::ObjectHeaders::default()), Some(range), &reply)
                .is_err()
        );
        reply.content = sdk::Content::Text;
        assert!(
            Extra::default()
                .project(Some(&spec), Some(range), &reply)
                .is_err()
        );
        reply.content = sdk::Content::Binary;
        let extra = Extra::default()
            .project(Some(&spec), Some(range), &reply)
            .ok()
            .unwrap();
        assert_eq!(
            extra.text(),
            "Accept-Ranges: bytes\r\nContent-Range: bytes 5-5/7\r\n"
        );
    }

    #[test]
    fn a_numeric_if_match_is_only_an_input_to_an_opted_in_write() {
        let mut spec = sdk::ObjectHeaders {
            request_numbers: vec!["If-Match".into()],
            ..Default::default()
        };
        let put = sdk::Source::Put("/sample".into());
        assert!(valid(&spec, &put));
        assert!(!valid(&spec, &sdk::Source::Get("/sample".into())));
        spec.request_numbers.push("IF-match".into());
        assert!(!valid(&spec, &put));
        spec.request_numbers.pop();
        spec.response_numbers.push("If-Match".into());
        assert!(!valid(&spec, &put));
        spec.response_numbers.clear();
        spec.verify_sha256 = Some("if-match".into());
        assert!(!valid(&spec, &put));
        spec.verify_sha256 = None;
        let target = sdk::Target::Object {
            max_reply: 128,
            headers: Some(Box::new(spec)),
        };
        let tag = httparse::Header {
            name: "if-MATCH",
            value: b"\"18446744073709551615\"",
        };
        let received = Received::parse(&[tag]);
        assert_eq!(
            received.inputs(&target, &[]).ok(),
            Some(BTreeMap::from([("If-Match".to_owned(), u64::MAX)]))
        );
        assert_eq!(
            received.inputs(&sdk::Target::Handler, &[]).ok(),
            Some(BTreeMap::new())
        );
        assert!(Received::parse(&[tag, tag]).inputs(&target, &[]).is_err());
        for raw in [
            "1",
            "\"+1\"",
            "\"01\"",
            "W/\"1\"",
            "*",
            "\"1\", \"2\"",
            "\"18446744073709551616\"",
            "\"\"",
            "\"string\"",
        ] {
            let invalid = httparse::Header {
                value: raw.as_bytes(),
                ..tag
            };
            assert!(
                Received::parse(&[invalid]).inputs(&target, &[]).is_err(),
                "{raw}"
            );
        }
    }

    #[test]
    fn only_distinct_public_fields_are_declarable() {
        let source = sdk::Source::Put("/sample".into());
        let mut spec = sdk::ObjectHeaders {
            request_numbers: vec!["X-Clip-Offset".into()],
            ..Default::default()
        };
        assert!(valid(&spec, &source));
        for name in [
            "Content-Length",
            "X-Vibeshine-Audit",
            "X-Credential-Id",
            "X-Request-Token",
            "x-FORWARDED-For",
            "X-Content-Type-Options",
            "X-Clip-Offset\r\nOther",
            "X-Clip-SessionId",
            "X-Clip-",
            "x-clip-offset",
        ] {
            spec.verify_sha256 = Some(name.to_owned());
            assert!(!valid(&spec, &source), "{name:?}");
        }
        spec.verify_sha256 = None;
        spec.response_numbers = (0..9).map(|i| format!("X-Clip-{i}")).collect();
        assert!(!valid(&spec, &source));
        spec.response_numbers.pop();
        assert!(valid(&spec, &source));
    }

    #[test]
    fn duplicates_missing_fields_and_undeclared_outputs_fail_one_call_only() {
        let name = "X-Clip-Offset";
        let spec = sdk::ObjectHeaders {
            request_numbers: vec![name.into()],
            response_numbers: vec![name.into()],
            ..Default::default()
        };
        let target = sdk::Target::Object {
            max_reply: 128,
            headers: Some(Box::new(spec.clone())),
        };
        let one = httparse::Header {
            name: "x-clip-offset",
            value: b"30",
        };
        for headers in [
            vec![],
            vec![one, httparse::Header { name, value: b"30" }],
            vec![httparse::Header { name, value: b"-2" }],
            vec![httparse::Header {
                name,
                value: b"18446744073709551616",
            }],
        ] {
            assert!(Received::parse(&headers).inputs(&target, &[]).is_err());
        }
        let numbers = Received::parse(&[
            one,
            httparse::Header {
                name: "X-Other-Field",
                value: b"123",
            },
        ])
        .inputs(&target, &[])
        .unwrap_or_else(|_| panic!("valid declared metadata"));
        assert_eq!(numbers, BTreeMap::from([(name.to_string(), 30)]));
        let mut response = sdk::Response::text("ok");
        response.numbers.insert("X-Other-Field".into(), 1);
        assert!(
            Extra::default()
                .project(Some(&spec), None, &response)
                .is_err()
        );
        response.numbers = numbers;
        assert!(Extra::default().project(None, None, &response).is_err());
        assert_eq!(
            Extra::default()
                .project(Some(&spec), None, &response)
                .unwrap_or_else(|_| panic!("valid declared metadata"))
                .text(),
            "X-Clip-Offset: 30\r\n"
        );
    }
}
