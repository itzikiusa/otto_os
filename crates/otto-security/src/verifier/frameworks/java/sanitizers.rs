//! CWE-typed Java framework & library sanitizers, safe framework builders (Spring LDAP,
//! Apache Commons Validator), and URL/path prefix helpers.

use crate::verifier::eval::{
    AbstractValue, CWE_MASK_ALL_INJECTION, CWE_MASK_CMDI, CWE_MASK_CRLF, CWE_MASK_LDAPI,
    CWE_MASK_PATH, CWE_MASK_REDIRECT, CWE_MASK_XPATHI, CWE_MASK_XSS,
};

/// URL-component encoders neutralize HTML markup and CR/LF, NEVER open redirects
/// (`"https://" + UriUtils.encode(host, UTF_8)` leaves `evil.com` intact).
const URL_COMPONENT_MASK: u32 = CWE_MASK_XSS | CWE_MASK_CRLF;

/// Matches ONLY an exact simple class name (`HtmlUtils`) or dot-qualified class name
/// (`org.springframework.web.util.HtmlUtils`), never an arbitrary identifier suffix such as
/// `myHtmlUtils`.
pub(crate) fn is_exact_class_receiver(obj: &str, class_name: &str) -> bool {
    obj == class_name
        || obj
            .strip_suffix(class_name)
            .is_some_and(|prefix| prefix.ends_with('.'))
}

/// Returns the CWE mask a framework / library sanitizer call protects against, or `None` when
/// the call is not a modelled sanitizer. The sanitized input is the argument at
/// [`framework_sanitizer_input_index`].
pub(crate) fn framework_sanitizer_mask(obj_txt: &str, mname: &str) -> Option<u32> {
    let obj = obj_txt.trim();
    if obj.is_empty() {
        return None;
    }
    spring_sanitizer_mask(obj, mname)
        .or_else(|| owasp_encoder_mask(obj, mname))
        .or_else(|| esapi_mask(obj, mname))
        .or_else(|| commons_sanitizer_mask(obj, mname))
        .or_else(|| guava_jsoup_mask(obj, mname))
        .or_else(|| unbescape_mask(obj, mname))
        .or_else(|| antisamy_validator_mask(obj, mname))
}

/// Index of the argument a sanitizer cleans (ESAPI codec / validator APIs take a leading
/// codec or context argument).
pub(crate) fn framework_sanitizer_input_index(mname: &str) -> usize {
    match mname {
        "encodeForOS"
        | "getValidFileName"
        | "getValidDirectoryPath"
        | "getValidRedirectLocation"
        | "getValidSafeHTML" => 1,
        _ => 0,
    }
}

fn spring_sanitizer_mask(obj: &str, mname: &str) -> Option<u32> {
    if is_exact_class_receiver(obj, "HtmlUtils")
        && matches!(mname, "htmlEscape" | "htmlEscapeDecimal" | "htmlEscapeHex")
    {
        return Some(CWE_MASK_XSS);
    }
    if is_exact_class_receiver(obj, "UriUtils") {
        // `encode` escapes every non-unreserved char (neutralizes HTML markup and CR/LF,
        // NOT open redirect); component encoders keep `/` and `:` so they neutralize CR/LF only.
        return match mname {
            "encode" => Some(URL_COMPONENT_MASK),
            "encodePath" | "encodePathSegment" | "encodeQuery" | "encodeQueryParam"
            | "encodeFragment" => Some(CWE_MASK_CRLF),
            _ => None,
        };
    }
    if is_exact_class_receiver(obj, "NumberUtils")
        && matches!(
            mname,
            "parseNumber"
                | "toInt"
                | "toLong"
                | "toDouble"
                | "toFloat"
                | "toShort"
                | "toByte"
                | "createInteger"
                | "createLong"
                | "createBigInteger"
                | "createBigDecimal"
                | "createDouble"
                | "createFloat"
                | "createNumber"
        )
    {
        return Some(CWE_MASK_ALL_INJECTION);
    }
    if is_exact_class_receiver(obj, "StringUtils") && mname == "trimAllWhitespace" {
        return Some(CWE_MASK_CRLF);
    }
    // Spring LDAP RFC 4515 filter escaper ONLY (never `nameEncode`, which escapes DNs, not filters).
    if is_exact_class_receiver(obj, "LdapEncoder") && mname == "filterEncode" {
        return Some(CWE_MASK_LDAPI);
    }
    // Apache Directory API.
    if is_exact_class_receiver(obj, "FilterEncoder") && mname == "encodeFilterValue" {
        return Some(CWE_MASK_LDAPI);
    }
    None
}

fn owasp_encoder_mask(obj: &str, mname: &str) -> Option<u32> {
    if !is_exact_class_receiver(obj, "Encode") {
        return None;
    }
    match mname {
        // HTML / XML text & attribute escapers only — never forCDATA, forXmlComment,
        // forJavaScript*, or forCss* (none of which escape HTML `<`/`>`).
        "forHtml"
        | "forHtmlContent"
        | "forHtmlAttribute"
        | "forHtmlUnquotedAttribute"
        | "forXml"
        | "forXmlContent"
        | "forXmlAttribute" => Some(CWE_MASK_XSS),
        "forUriComponent" => Some(URL_COMPONENT_MASK),
        "forUri" => Some(CWE_MASK_CRLF),
        _ => None,
    }
}

fn esapi_mask(obj: &str, mname: &str) -> Option<u32> {
    // UnboundID `Filter.encodeValue(x)`.
    if mname == "encodeValue" && is_exact_class_receiver(obj, "Filter") {
        return Some(CWE_MASK_LDAPI);
    }
    let is_esapi_encoder = is_exact_class_receiver(obj, "ESAPI")
        || obj == "ESAPI.encoder()"
        || obj.ends_with(".ESAPI.encoder()");
    if is_esapi_encoder {
        let mask = match mname {
            // HTML/XML encoders only; JS/CSS/VBScript do not escape HTML `<`/`>`,
            // `encodeForSQL` does not add quotes (numeric SQLi bypass), and `encodeForDN`
            // does not escape LDAP filter `*()`.
            "encodeForHTML"
            | "encodeForHTMLAttribute"
            | "encodeForXML"
            | "encodeForXMLAttribute" => Some(CWE_MASK_XSS),
            "encodeForURL" => Some(URL_COMPONENT_MASK),
            "encodeForOS" => Some(CWE_MASK_CMDI),
            "encodeForLDAP" => Some(CWE_MASK_LDAPI),
            "encodeForXPath" => Some(CWE_MASK_XPATHI),
            _ => None,
        };
        if mask.is_some() {
            return mask;
        }
    }
    let is_esapi_validator = is_exact_class_receiver(obj, "ESAPI")
        || obj == "ESAPI.validator()"
        || obj.ends_with(".ESAPI.validator()");
    if is_esapi_validator {
        return match mname {
            "getValidFileName" | "getValidDirectoryPath" => Some(CWE_MASK_PATH),
            "getValidRedirectLocation" => Some(CWE_MASK_REDIRECT),
            "getValidSafeHTML" => Some(CWE_MASK_XSS),
            _ => None,
        };
    }
    None
}

fn commons_sanitizer_mask(obj: &str, mname: &str) -> Option<u32> {
    if is_exact_class_receiver(obj, "StringEscapeUtils")
        && matches!(mname, "escapeHtml4" | "escapeHtml3" | "escapeHtml")
    {
        return Some(CWE_MASK_XSS);
    }
    if is_exact_class_receiver(obj, "StringEscapeUtils")
        && matches!(mname, "escapeXml" | "escapeXml10" | "escapeXml11")
    {
        return Some(CWE_MASK_XSS | crate::verifier::eval::XML_ESCAPED);
    }
    if is_exact_class_receiver(obj, "StringUtils")
        && matches!(mname, "normalizeSpace" | "deleteWhitespace")
    {
        return Some(CWE_MASK_CRLF);
    }
    if is_exact_class_receiver(obj, "TextUtils") && mname == "htmlEncode" {
        // Struts 2 `org.apache.struts2.util.TextUtils`
        return Some(CWE_MASK_XSS);
    }
    None
}

fn guava_jsoup_mask(obj: &str, mname: &str) -> Option<u32> {
    if mname == "escape" {
        if obj == "HtmlEscapers.htmlEscaper()"
            || obj.ends_with(".HtmlEscapers.htmlEscaper()")
            || obj == "XmlEscapers.xmlContentEscaper()"
            || obj.ends_with(".XmlEscapers.xmlContentEscaper()")
            || obj == "XmlEscapers.xmlAttributeEscaper()"
            || obj.ends_with(".XmlEscapers.xmlAttributeEscaper()")
            || is_exact_class_receiver(obj, "Entities")
        {
            return Some(CWE_MASK_XSS);
        }
        if obj == "UrlEscapers.urlFormParameterEscaper()"
            || obj.ends_with(".UrlEscapers.urlFormParameterEscaper()")
        {
            return Some(URL_COMPONENT_MASK);
        }
        if obj == "UrlEscapers.urlPathSegmentEscaper()"
            || obj.ends_with(".UrlEscapers.urlPathSegmentEscaper()")
            || obj == "UrlEscapers.urlFragmentEscaper()"
            || obj.ends_with(".UrlEscapers.urlFragmentEscaper()")
        {
            return Some(CWE_MASK_CRLF);
        }
    }
    if mname == "tryParse"
        && (is_exact_class_receiver(obj, "Ints")
            || is_exact_class_receiver(obj, "Longs")
            || is_exact_class_receiver(obj, "Doubles")
            || is_exact_class_receiver(obj, "Floats"))
    {
        return Some(CWE_MASK_ALL_INJECTION);
    }
    if mname == "clean" && is_exact_class_receiver(obj, "Jsoup") {
        return Some(CWE_MASK_XSS);
    }
    // OWASP Java HTML Sanitizer `Sanitizers.*.sanitize(html)`
    if mname == "sanitize" && (obj.starts_with("Sanitizers.") || obj.contains(".Sanitizers.")) {
        return Some(CWE_MASK_XSS);
    }
    None
}

fn unbescape_mask(obj: &str, mname: &str) -> Option<u32> {
    let xss = (is_exact_class_receiver(obj, "HtmlEscape") && mname.starts_with("escapeHtml"))
        || (is_exact_class_receiver(obj, "XmlEscape") && mname.starts_with("escapeXml"));
    if xss {
        return Some(CWE_MASK_XSS);
    }
    if is_exact_class_receiver(obj, "UriEscape") && mname.starts_with("escapeUri") {
        return Some(CWE_MASK_CRLF);
    }
    None
}

const COMMONS_TYPED_VALIDATORS: &[&str] = &[
    "IntegerValidator",
    "LongValidator",
    "ShortValidator",
    "ByteValidator",
    "DoubleValidator",
    "FloatValidator",
    "BigDecimalValidator",
    "BigIntegerValidator",
    "DateValidator",
    "TimeValidator",
    "CalendarValidator",
];

/// OWASP AntiSamy (`AntiSamy.scan`) and Apache Commons Validator typed routines
/// (`IntegerValidator.getInstance().validate(...)` -> typed numeric/date return value).
fn antisamy_validator_mask(obj: &str, mname: &str) -> Option<u32> {
    if mname == "scan"
        && (is_exact_class_receiver(obj, "AntiSamy")
            || obj.starts_with("new AntiSamy(")
            || obj == "antiSamy")
    {
        return Some(CWE_MASK_XSS);
    }
    if mname == "validate" {
        let is_typed_validator = COMMONS_TYPED_VALIDATORS.iter().any(|cls| {
            is_exact_class_receiver(obj, cls)
                || obj
                    .strip_suffix(".getInstance()")
                    .is_some_and(|base| is_exact_class_receiver(base, cls))
        });
        if is_typed_validator {
            return Some(CWE_MASK_ALL_INJECTION);
        }
    }
    None
}

// ---------------------------------------------------------------------------------------------
// Safe framework builders & URL prefix helper (prevents augmentation false positives)
// ---------------------------------------------------------------------------------------------

const SPRING_LDAP_VALUE_FILTERS: &[&str] = &[
    "EqualsFilter",
    "LikeFilter",
    "WhitespaceWildcardsFilter",
    "GreaterThanOrEqualsFilter",
    "LessThanOrEqualsFilter",
    "PresentFilter",
];

const SPRING_LDAP_COMPOSITE_FILTERS: &[&str] = &["AndFilter", "OrFilter", "NotFilter"];

/// Evaluates known safe framework constructors (such as Spring LDAP `EqualsFilter`) whose
/// value arguments are automatically escaped for their target domain.
pub(crate) fn eval_safe_builder_ctor(
    ctor_ty: &str,
    args: &[AbstractValue],
) -> Option<AbstractValue> {
    if SPRING_LDAP_VALUE_FILTERS.contains(&ctor_ty) {
        // Arg 0 is the LDAP attribute name (not escaped); arg 1+ is the auto-escaped value.
        if args
            .first()
            .is_some_and(|a| a.is_tainted_for(CWE_MASK_LDAPI))
        {
            return Some(AbstractValue::Tainted);
        }
        let val = args
            .iter()
            .skip(1)
            .fold(AbstractValue::Clean, |acc, v| acc.join(v));
        return Some(val.with_sanitized(CWE_MASK_LDAPI));
    }
    if SPRING_LDAP_COMPOSITE_FILTERS.contains(&ctor_ty) {
        let joined = args.iter().fold(AbstractValue::Clean, |acc, v| acc.join(v));
        return Some(if joined.is_tainted_for(CWE_MASK_LDAPI) {
            AbstractValue::Tainted
        } else {
            joined.with_sanitized(CWE_MASK_LDAPI)
        });
    }
    None
}

/// Evaluates known safe framework builder method calls (Spring LDAP `Filter.encode()`,
/// `LdapQueryBuilder.query().where("uid").is(user)`, Commons Validator `UrlValidator.isValid`).
pub(crate) fn eval_safe_builder_call(
    obj_txt: &str,
    recv_class: Option<&str>,
    recv_val: &AbstractValue,
    mname: &str,
    args: &[AbstractValue],
) -> Option<AbstractValue> {
    // Apache Commons Validator boolean predicates return clean booleans without claiming
    // the input string itself is SSRF-safe (UrlValidator allows arbitrary external hosts).
    if mname == "isValid"
        && (recv_class.is_some_and(|c| {
            matches!(
                c,
                "UrlValidator" | "EmailValidator" | "DomainValidator" | "InetAddressValidator"
            )
        }) || obj_txt.contains("UrlValidator")
            || obj_txt.contains("EmailValidator")
            || obj_txt.contains("DomainValidator"))
    {
        return Some(AbstractValue::Clean);
    }
    let is_ldap_filter = recv_class.is_some_and(|c| {
        SPRING_LDAP_VALUE_FILTERS.contains(&c)
            || SPRING_LDAP_COMPOSITE_FILTERS.contains(&c)
            || matches!(c, "Filter" | "AbstractFilter" | "BinaryLogicalFilter")
    });
    if is_ldap_filter {
        if mname == "encode" && args.is_empty() {
            return Some(recv_val.clone());
        }
        if matches!(mname, "and" | "or") {
            let joined = args.iter().fold(recv_val.clone(), |acc, v| acc.join(v));
            return Some(if joined.is_tainted_for(CWE_MASK_LDAPI) {
                AbstractValue::Tainted
            } else {
                joined.with_sanitized(CWE_MASK_LDAPI)
            });
        }
    }
    // `LdapNameBuilder.add("ou", x)` and `filter("(uid={0})", x)` encode the values passed in.
    if obj_txt.contains("LdapNameBuilder") && matches!(mname, "add" | "build") {
        let joined = args.iter().fold(recv_val.clone(), |acc, v| acc.join(v));
        let name_ok = args.len() != 1 || !joined.is_tainted_for(CWE_MASK_LDAPI);
        return Some(if name_ok {
            joined.with_sanitized(CWE_MASK_LDAPI)
        } else {
            AbstractValue::Tainted
        });
    }
    if obj_txt.contains("LdapQueryBuilder")
        && mname == "filter"
        && args.len() > 1
        && matches!(args[0], AbstractValue::ConstStr(_))
    {
        let values = args.iter().fold(AbstractValue::Clean, |acc, v| acc.join(v));
        return Some(values.with_sanitized(CWE_MASK_LDAPI));
    }
    // Spring LDAP `LdapQueryBuilder.query().where("uid").is(val)`
    if is_exact_class_receiver(obj_txt, "LdapQueryBuilder") && mname == "query" {
        return Some(AbstractValue::SafeFor(CWE_MASK_LDAPI));
    }
    let is_ldap_query_chain = recv_class.is_some_and(|c| {
        matches!(
            c,
            "LdapQueryBuilder" | "ContainerCriteria" | "ConditionCriteria"
        )
    }) || obj_txt.contains("LdapQueryBuilder")
        || obj_txt.ends_with("query()")
        || obj_txt.contains(".where(");
    if is_ldap_query_chain {
        if matches!(mname, "where" | "and" | "or") {
            if recv_val.is_tainted_for(CWE_MASK_LDAPI)
                || args
                    .first()
                    .is_some_and(|a| a.is_tainted_for(CWE_MASK_LDAPI))
            {
                return Some(AbstractValue::Tainted);
            }
            return Some(AbstractValue::SafeFor(CWE_MASK_LDAPI));
        }
        if matches!(
            mname,
            "is" | "like" | "gte" | "lte" | "whitespaceWildcardsLike" | "isPresent"
        ) {
            if recv_val.is_tainted_for(CWE_MASK_LDAPI) {
                return Some(AbstractValue::Tainted);
            }
            return Some(
                args.first()
                    .map(|a| a.with_sanitized(CWE_MASK_LDAPI))
                    .unwrap_or(AbstractValue::SafeFor(CWE_MASK_LDAPI)),
            );
        }
    }
    None
}

/// Returns true when `prefix` starts with `http://` or `https://` followed by a non-empty
/// constant host/authority (no URI-template `{`/`}`, userinfo `@`, query `?`, fragment `#`,
/// or whitespace) terminated by `/`, so appending untrusted text after it cannot control the
/// scheme or target host.
pub(crate) fn is_fixed_host_url_prefix(prefix: &str) -> bool {
    let Some(rest) = prefix
        .strip_prefix("https://")
        .or_else(|| prefix.strip_prefix("http://"))
    else {
        return false;
    };
    let Some(slash) = rest.find('/') else {
        return false;
    };
    let host = &rest[..slash];
    !host.is_empty()
        && !host.bytes().any(|b| {
            matches!(
                b,
                b'{' | b'}' | b'@' | b'?' | b'#' | b'\\' | b' ' | b'\t' | b'\r' | b'\n'
            )
        })
}

/// Joins all-`ConstStr` path constructor/factory arguments (`new File("/srv", "data")`,
/// `Paths.get("/srv", "data")`) into a single `ConstStr` path.
pub(crate) fn join_const_path_args(args: &[AbstractValue]) -> Option<AbstractValue> {
    if args.is_empty() {
        return None;
    }
    let mut parts = Vec::with_capacity(args.len());
    for a in args {
        match a {
            AbstractValue::ConstStr(s) => parts.push(s.as_str()),
            _ => return None,
        }
    }
    let mut out = String::new();
    for (i, p) in parts.iter().enumerate() {
        if i > 0 && !out.ends_with(['/', '\\']) && !p.starts_with(['/', '\\']) {
            out.push('/');
        }
        out.push_str(p);
    }
    Some(AbstractValue::ConstStr(out))
}

/// Returns true when a constant `Path` string represents a non-trivial base directory
/// (rejecting empty strings, `/`, `\`, `.`, `..`, and bare Windows drive roots like `C:\`).
pub(crate) fn is_nontrivial_const_path_dir(s: &str) -> bool {
    let trimmed = s.trim().trim_end_matches(['/', '\\']);
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return false;
    }
    if trimmed.len() == 2 && trimmed.as_bytes()[1] == b':' {
        return false;
    }
    true
}

// ---------------------------------------------------------------------------------------------
// JDK pure evaluation & type helpers
// ---------------------------------------------------------------------------------------------

/// Extracts a leading package qualifier from a Java type or static class receiver
/// (`com.other.QueryText` -> `Some("com.other")`, `QueryText` -> `None`).
pub(crate) fn extract_type_package(raw: &str) -> Option<String> {
    let no_generics = raw.split('<').next().unwrap_or(raw).trim();
    let no_arr = no_generics.trim_end_matches("[]").trim();
    let (pkg, cls) = no_arr.rsplit_once('.')?;
    let pkg = pkg.trim();
    let cls = cls.trim();
    if !pkg.is_empty()
        && cls.chars().next().is_some_and(|c| c.is_ascii_uppercase())
        && pkg.split('.').all(|seg| {
            !seg.is_empty() && seg.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        })
    {
        Some(pkg.to_owned())
    } else {
        None
    }
}

pub(crate) fn is_trusted_jvm_property(prop: &str) -> bool {
    matches!(
        prop,
        "os.name"
            | "os.arch"
            | "os.version"
            | "user.dir"
            | "user.home"
            | "user.name"
            | "java.io.tmpdir"
            | "java.home"
            | "java.version"
            | "file.separator"
            | "path.separator"
            | "line.separator"
    )
}

/// Pure JDK static/instance method evaluation (`String`, `Integer.parseInt`, `Base64`,
/// `Paths.get`/`Path.of`, `String` instance transforms, and `Path` value-preserving getters).
pub(crate) fn eval_jdk_pure_method(
    obj_txt: &str,
    is_instance_receiver: bool,
    recv_class: Option<&str>,
    recv: &AbstractValue,
    mname: &str,
    args: &[AbstractValue],
) -> Option<AbstractValue> {
    if obj_txt == "String" {
        return match mname {
            "valueOf" => Some(args.first().cloned().unwrap_or(AbstractValue::Unknown)),
            "format" => Some(args.iter().fold(AbstractValue::Clean, |acc, v| acc.join(v))),
            _ => None,
        };
    }
    if matches!(
        mname,
        "parseInt" | "parseLong" | "parseDouble" | "parseFloat" | "parseBoolean"
    ) && matches!(
        obj_txt,
        "Integer" | "Long" | "Double" | "Float" | "Boolean" | "Short" | "Byte"
    ) {
        return Some(AbstractValue::Clean);
    }
    if matches!(mname, "get" | "of")
        && (is_exact_class_receiver(obj_txt, "Paths") || is_exact_class_receiver(obj_txt, "Path"))
    {
        if let Some(const_path) = join_const_path_args(args) {
            return Some(const_path);
        }
        return Some(
            if args.iter().any(|a| matches!(a, AbstractValue::Tainted)) {
                AbstractValue::Tainted
            } else {
                AbstractValue::Unknown
            },
        );
    }
    if matches!(
        mname,
        "decode" | "decodeBase64" | "encodeBase64" | "encodeToString"
    ) && (obj_txt.contains("Base64")
        || obj_txt.contains("Decoder")
        || obj_txt.contains("Encoder"))
    {
        let input = args.first().unwrap_or(recv);
        return Some(if input.is_always_safe() {
            AbstractValue::Clean
        } else if matches!(input, AbstractValue::Tainted) {
            AbstractValue::Tainted
        } else {
            AbstractValue::Unknown
        });
    }
    if !is_instance_receiver {
        return None;
    }
    eval_jdk_instance_method(recv_class, recv, mname, args)
}

/// Instance-only JDK methods: never apply to static utility classes, unqualified calls, or
/// receivers whose known class is outside standard JDK value types (so user-defined overrides
/// like `SafeBox.toString()` or non-JDK `foo.length()` are never intercepted).
fn eval_jdk_instance_method(
    recv_class: Option<&str>,
    recv: &AbstractValue,
    mname: &str,
    args: &[AbstractValue],
) -> Option<AbstractValue> {
    if let Some(cls) = recv_class {
        if !matches!(
            cls,
            "String"
                | "CharSequence"
                | "StringBuilder"
                | "StringBuffer"
                | "File"
                | "Path"
                | "URI"
                | "URL"
                | "StringTokenizer"
                | "Class"
                | "Integer"
                | "Long"
                | "Short"
                | "Byte"
                | "Double"
                | "Float"
                | "Boolean"
                | "Character"
                | "UUID"
                | "BigInteger"
                | "BigDecimal"
        ) {
            return None;
        }
    }
    match mname {
        "charAt" => {
            if let (AbstractValue::ConstStr(s), Some(i)) =
                (recv, args.first().and_then(AbstractValue::as_const_int))
            {
                if i >= 0 {
                    if let Some(ch) = s.chars().nth(i as usize) {
                        return Some(AbstractValue::ConstChar(ch));
                    }
                }
            }
            Some(if recv.is_always_safe() {
                AbstractValue::Clean
            } else {
                recv.clone()
            })
        }
        "length" => {
            if let AbstractValue::ConstStr(s) = recv {
                return Some(AbstractValue::ConstInt(s.chars().count() as i64));
            }
            Some(AbstractValue::Clean)
        }
        "substring" => {
            if let AbstractValue::ConstStr(s) = recv {
                let chars: Vec<char> = s.chars().collect();
                if let Some(start) = args.first().and_then(AbstractValue::as_const_int) {
                    let st = start.max(0) as usize;
                    let end = args
                        .get(1)
                        .and_then(AbstractValue::as_const_int)
                        .map(|e| e.max(0) as usize)
                        .unwrap_or(chars.len());
                    if st <= end && end <= chars.len() {
                        return Some(AbstractValue::ConstStr(chars[st..end].iter().collect()));
                    }
                }
            }
            Some(recv.clone())
        }
        "toLowerCase" => Some(match recv {
            AbstractValue::ConstStr(s) => AbstractValue::ConstStr(s.to_lowercase()),
            _ => recv.clone(),
        }),
        "toUpperCase" => Some(match recv {
            AbstractValue::ConstStr(s) => AbstractValue::ConstStr(s.to_uppercase()),
            _ => recv.clone(),
        }),
        "trim" | "strip" => Some(match recv {
            AbstractValue::ConstStr(s) => AbstractValue::ConstStr(s.trim().to_owned()),
            _ => recv.clone(),
        }),
        "concat" => {
            let rhs = args.first().unwrap_or(&AbstractValue::Unknown);
            Some(match (recv.as_const_str(), rhs.as_const_str()) {
                (Some(a), Some(b)) => AbstractValue::ConstStr(format!("{a}{b}")),
                _ => recv.join(rhs),
            })
        }
        "split" => Some(if recv.is_always_safe() {
            AbstractValue::Clean
        } else {
            recv.clone()
        }),
        "equals" => {
            if let (AbstractValue::ConstStr(a), Some(AbstractValue::ConstStr(b))) =
                (recv, args.first())
            {
                return Some(AbstractValue::ConstBool(a == b));
            }
            Some(AbstractValue::Unknown)
        }
        "equalsIgnoreCase" => {
            if let (AbstractValue::ConstStr(a), Some(AbstractValue::ConstStr(b))) =
                (recv, args.first())
            {
                return Some(AbstractValue::ConstBool(a.eq_ignore_ascii_case(b)));
            }
            Some(AbstractValue::Unknown)
        }
        "startsWith" => {
            if let (AbstractValue::ConstStr(a), Some(AbstractValue::ConstStr(b))) =
                (recv, args.first())
            {
                return Some(AbstractValue::ConstBool(a.starts_with(b.as_str())));
            }
            Some(AbstractValue::Unknown)
        }
        "endsWith" => {
            if let (AbstractValue::ConstStr(a), Some(AbstractValue::ConstStr(b))) =
                (recv, args.first())
            {
                return Some(AbstractValue::ConstBool(a.ends_with(b.as_str())));
            }
            Some(AbstractValue::Unknown)
        }
        "indexOf" => {
            if let (AbstractValue::ConstStr(a), Some(AbstractValue::ConstStr(b))) =
                (recv, args.first())
            {
                let idx = a.find(b.as_str()).map(|i| i as i64).unwrap_or(-1);
                return Some(AbstractValue::ConstInt(idx));
            }
            Some(AbstractValue::Clean)
        }
        "toCharArray" | "getBytes" | "toString" | "getAbsolutePath" | "getCanonicalPath"
        | "getPath" | "getFile" | "getFD" | "toPath" | "toFile" | "toURI" | "toURL"
        | "nextToken" | "normalize" | "toAbsolutePath" | "getFileName"
            if args.is_empty() =>
        {
            Some(recv.clone())
        }
        "getResource" | "getResourceAsStream" => {
            if args.iter().all(AbstractValue::is_always_safe) {
                Some(AbstractValue::Clean)
            } else {
                Some(AbstractValue::Unknown)
            }
        }
        _ => None,
    }
}
