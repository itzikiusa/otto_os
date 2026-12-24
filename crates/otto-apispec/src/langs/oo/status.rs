//! HTTP status codes by the many names libraries give them.

use super::eval::Val;
use super::room::spent;

/// The status a constant, a factory method or an exception is named after:
/// `CREATED`, `SC_CREATED`, `Status201Created`, `CREATED_201`, `createdAtRoute`.
pub(crate) fn status_named(word: &str) -> Option<i64> {
    let digits: String = word.chars().filter(char::is_ascii_digit).collect();
    if digits.len() == 3 {
        return digits.parse().ok().filter(|n| (100..600).contains(n));
    }
    if !digits.is_empty() {
        return None;
    }
    let mut plain: String = word
        .chars()
        .filter(char::is_ascii_alphabetic)
        .collect::<String>()
        .to_lowercase();
    if word.starts_with("SC_") {
        plain = plain[2..].to_owned();
    }
    Some(match plain.as_str() {
        "continue" => 100,
        "switchingprotocols" => 101,
        "ok" => 200,
        "created" | "createdataction" | "createdatroute" => 201,
        "accepted" | "acceptedataction" | "acceptedatroute" => 202,
        "nonauthoritativeinformation" => 203,
        "nocontent" => 204,
        "resetcontent" => 205,
        "partialcontent" => 206,
        "multistatus" => 207,
        "multiplechoices" => 300,
        "movedpermanently" | "moved" => 301,
        "found" | "movedtemporarily" | "redirect" => 302,
        "seeother" => 303,
        "notmodified" => 304,
        "temporaryredirect" | "redirectkeepverb" => 307,
        "permanentredirect" => 308,
        "badrequest" => 400,
        "unauthorized" => 401,
        "paymentrequired" => 402,
        "forbidden" | "forbid" => 403,
        "notfound" => 404,
        "methodnotallowed" => 405,
        "notacceptable" => 406,
        "requesttimeout" => 408,
        "conflict" => 409,
        "gone" => 410,
        "lengthrequired" => 411,
        "preconditionfailed" => 412,
        "payloadtoolarge" | "requestentitytoolarge" | "contenttoolarge" | "requesttoolong" => 413,
        "uritoolong" | "requesturitoolong" => 414,
        "unsupportedmediatype" => 415,
        "expectationfailed" => 417,
        "iamateapot" | "imateapot" | "teapot" => 418,
        "unprocessableentity" | "unprocessablecontent" | "unprocessable" => 422,
        "locked" => 423,
        "faileddependency" => 424,
        "tooearly" => 425,
        "upgraderequired" => 426,
        "preconditionrequired" => 428,
        "toomanyrequests" => 429,
        "unavailableforlegalreasons" => 451,
        "internalservererror" | "servererror" | "internalerror" => 500,
        "notimplemented" => 501,
        "badgateway" => 502,
        "serviceunavailable" => 503,
        "gatewaytimeout" => 504,
        "insufficientstorage" => 507,
        _ => return None,
    })
}

/// The status a value stands for, when it is a status at all.
pub(crate) fn status_of(val: &Val) -> Option<i64> {
    if spent() {
        return None;
    }
    match val {
        Val::Int(n) => Some(*n).filter(|n| (100..600).contains(n)),
        Val::Str(s) => s.parse().ok().filter(|n| (100..600).contains(n)),
        Val::Sym(s) if !s.is_call => status_named(&s.name),
        // `HttpStatus.valueOf(422)`, `HttpStatus.CREATED.value()`.
        Val::Sym(s) => s
            .args
            .iter()
            .filter(|(_, v)| !matches!(v, Val::Str(_)))
            .find_map(|(_, v)| status_of(v))
            .or_else(|| s.recv.as_ref().and_then(status_of))
            .or_else(|| status_named(&s.name).filter(|_| s.recv.is_some())),
        Val::Any(list) => list.iter().find_map(status_of),
        _ => None,
    }
}

/// The status a framework answers with when an exception of this name is thrown.
pub(crate) fn status_of_exception(name: &str) -> Option<i64> {
    match name {
        "NotAuthorizedException" => return Some(401),
        "NotAllowedException" => return Some(405),
        "NotSupportedException" => return None,
        "InternalServerErrorException" => return Some(500),
        "BadHttpRequestException" => return Some(400),
        "AuthorizationDeniedException" => return Some(403),
        _ => {}
    }
    let plain = ["Exception", "Response", "Error", "Status"]
        .iter()
        .fold(name, |n, end| n.strip_suffix(end).unwrap_or(n));
    if plain == name {
        return None;
    }
    let plain = plain.strip_prefix("Http").unwrap_or(plain);
    status_named(plain).filter(|n| *n >= 300)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_every_library_give_their_status() {
        for (word, want) in [
            ("CREATED", 201),
            ("SC_NOT_FOUND", 404),
            ("Status201Created", 201),
            ("NO_CONTENT_204", 204),
            ("NoContent", 204),
            ("InternalServerError", 500),
        ] {
            assert_eq!(status_named(word), Some(want), "{word}");
        }
        assert_eq!(status_named("Orders"), None);
        assert_eq!(status_of_exception("NotFoundException"), Some(404));
        assert_eq!(status_of_exception("BadRequestResponse"), Some(400));
        assert_eq!(status_of_exception("EntityNotFoundException"), None);
        assert_eq!(status_of_exception("Conflict"), None);
    }
}
