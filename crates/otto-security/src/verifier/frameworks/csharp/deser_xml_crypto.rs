//! Unsafe deserialization, XML/XXE/XPath, LDAP, and weak cryptography matchers for C# / .NET.

use crate::verifier::frameworks::{FrameworkSinkHit, SinkArgScope};

use super::helpers::{
    hit, is_ctor_of, last_segment, lower_contains_any, raw_any_contains, type_or_recv_is,
};

const UNSAFE_FORMATTERS: &[&str] = &[
    "BinaryFormatter",
    "SoapFormatter",
    "NetDataContractSerializer",
    "LosFormatter",
    "ObjectStateFormatter",
    "FsPickler",
    "SharpSerializer",
];

const WEAK_HASH_CTORS: &[&str] = &[
    "MD5CryptoServiceProvider",
    "SHA1Managed",
    "SHA1CryptoServiceProvider",
    "MD5Cng",
    "SHA1Cng",
    // BouncyCastle.Cryptography weak hash digests.
    "MD5Digest",
    "Sha1Digest",
    "MD4Digest",
];

const WEAK_CIPHER_CTORS: &[&str] = &[
    "DESCryptoServiceProvider",
    "RC2CryptoServiceProvider",
    "TripleDESCryptoServiceProvider",
    // BouncyCastle.Cryptography weak cipher engines.
    "DesEngine",
    "DesEdeEngine",
    "RC4Engine",
    "RC2Engine",
    "BlowfishEngine",
];

/// Types whose `Key` is an encryption key.
pub(crate) fn is_symmetric_cipher(ty: &str) -> bool {
    matches!(
        ty,
        "Aes"
            | "AesManaged"
            | "AesCng"
            | "AesCryptoServiceProvider"
            | "RijndaelManaged"
            | "Rijndael"
            | "SymmetricAlgorithm"
            | "TripleDES"
            | "TripleDESCryptoServiceProvider"
            | "DES"
            | "DESCryptoServiceProvider"
    )
}

/// Unsafe deserialization (BinaryFormatter, SoapFormatter, NetDataContractSerializer,
/// LosFormatter, ObjectStateFormatter, JavaScriptSerializer, Newtonsoft.Json, MessagePack-CSharp,
/// YamlDotNet, XmlSerializer/DataContractSerializer dynamic type, FsPickler, Hyperion/Wire,
/// SharpSerializer) and System.Xml / System.Xml.Linq / HtmlAgilityPack (XXE / XPath injection).
pub(super) fn match_cs_deser_xml(
    func_txt: &str,
    m: &str,
    recv: &str,
    recv_type: Option<&str>,
    raw_args: &[&str],
) -> Option<FrameworkSinkHit> {
    const DESER: &str = "otto.verifier.csharp.unsafe-deserialization";
    const XXE: &str = "otto.verifier.csharp.xxe";
    const XPATH: &str = "otto.verifier.csharp.xpath-injection";
    let seg = last_segment(recv);
    if matches!(
        m,
        "Deserialize"
            | "UnsafeDeserialize"
            | "UnsafeDeserializeMethodResponse"
            | "ReadObject"
            | "UnPickle"
            | "UnPickleOfString"
    ) && (type_or_recv_is(recv_type, recv, UNSAFE_FORMATTERS)
        || recv_type.is_some_and(|t| lower_contains_any(t, &["hyperion", "wire.serializer"]))
        || lower_contains_any(
            recv,
            &[
                "hyperion",
                "wire.serializer",
                "wireserializer",
                "fspickler",
                "pickler",
            ],
        ))
    {
        return hit(
            "CWE-502",
            DESER,
            "Type-unsafe .NET serializer (BinaryFormatter/SoapFormatter/FsPickler/Hyperion/SharpSerializer/...) deserializes data.",
            SinkArgScope::Unconditional,
        );
    }
    // Untyped formatter locals (`var bf = new BinaryFormatter(); bf.Deserialize(ms)`): only fire
    // when the input stream argument (arg 0) is tainted, and exclude safe formatters (JSON/XML/etc.).
    let seg_l = seg.trim_start_matches('_').to_ascii_lowercase();
    let generic_unsafe_formatter = matches!(
        seg_l.as_str(),
        "bf" | "formatter" | "binformatter" | "binaryfmt" | "soapfmt" | "losfmt" | "ndcs"
    ) || (seg_l.ends_with("formatter")
        && !lower_contains_any(
            &seg_l,
            &[
                "json",
                "xml",
                "proto",
                "msgpack",
                "messagepack",
                "yaml",
                "toml",
                "csv",
                "text",
                "date",
                "number",
                "string",
                "log",
                "output",
                "input",
            ],
        ));
    if matches!(
        m,
        "Deserialize" | "UnsafeDeserialize" | "UnsafeDeserializeMethodResponse"
    ) && generic_unsafe_formatter
    {
        return hit(
            "CWE-502",
            DESER,
            "Tainted stream reaches a .NET formatter Deserialize call (BinaryFormatter/SoapFormatter/LosFormatter).",
            SinkArgScope::Index(0),
        );
    }
    if is_ctor_of(func_txt, m, &["JavaScriptSerializer"])
        && raw_any_contains(raw_args, &["SimpleTypeResolver"])
    {
        return hit(
            "CWE-502",
            DESER,
            "JavaScriptSerializer with SimpleTypeResolver enables arbitrary type instantiation.",
            SinkArgScope::Unconditional,
        );
    }
    // Newtonsoft.Json `TypeNameHandling` != `None` (`System.Text.Json.JsonSerializer` is safe).
    if matches!(
        m,
        "DeserializeObject" | "PopulateObject" | "Create" | "CreateDefault"
    ) && matches!(seg, "JsonConvert" | "JsonSerializer")
        && raw_any_contains(
            raw_args,
            &[
                "TypeNameHandling.All",
                "TypeNameHandling.Auto",
                "TypeNameHandling.Objects",
                "TypeNameHandling.Arrays",
            ],
        )
    {
        return hit(
            "CWE-502",
            DESER,
            "Json.NET TypeNameHandling other than None enables polymorphic gadget deserialization.",
            SinkArgScope::Unconditional,
        );
    }
    // MessagePack-CSharp: standard typed `Deserialize<T>` is safe; `Typeless` resolver is unsafe.
    if m == "Deserialize"
        && (recv.contains("MessagePackSerializer.Typeless")
            || (seg == "MessagePackSerializer"
                && raw_any_contains(
                    raw_args,
                    &[
                        "TypelessContractlessStandardResolver",
                        "TypelessObjectResolver",
                    ],
                )))
    {
        return hit(
            "CWE-502",
            DESER,
            "MessagePack-CSharp Typeless deserialization embeds arbitrary .NET type names.",
            SinkArgScope::Unconditional,
        );
    }
    // YamlDotNet: default `Deserializer` is safe; dynamic type discrimination is unsafe.
    if m == "WithTypeDiscriminatingNodeDeserializer" {
        return hit(
            "CWE-502",
            DESER,
            "YamlDotNet WithTypeDiscriminatingNodeDeserializer enables polymorphic type resolution.",
            SinkArgScope::Unconditional,
        );
    }
    // XmlSerializer / DataContractSerializer are safe with static `typeof(T)`, unsafe with dynamic `Type.GetType`.
    if is_ctor_of(func_txt, m, &["XmlSerializer", "DataContractSerializer"])
        && raw_any_contains(raw_args, &["Type.GetType"])
    {
        return hit(
            "CWE-502",
            DESER,
            "XmlSerializer/DataContractSerializer instantiated with dynamic Type.GetType.",
            SinkArgScope::Index(0),
        );
    }
    // Resource files hold serialized objects of any type.
    if is_ctor_of(func_txt, m, &["ResourceReader"]) {
        return hit(
            "CWE-502",
            DESER,
            "Tainted resource stream reaches ResourceReader, which deserializes any type.",
            SinkArgScope::Index(0),
        );
    }
    // XmlDocument.XmlResolver defaults to null on .NET Framework 4.5.2+ and all .NET Core/.NET
    // versions, so Load/LoadXml is safe by default; only explicit DtdProcessing.Parse is XXE.
    // Without a resolver the parser loads nothing from outside the document.
    let no_resolver = || {
        raw_args.iter().any(|a| {
            let packed: String = a.chars().filter(|c| !c.is_whitespace()).collect();
            packed.contains("XmlResolver=null")
        })
    };
    if m == "Create"
        && seg == "XmlReader"
        && raw_any_contains(raw_args, &["DtdProcessing.Parse"])
        && !no_resolver()
    {
        return hit(
            "CWE-611",
            XXE,
            "XmlReader created with DtdProcessing.Parse.",
            SinkArgScope::Unconditional,
        );
    }
    // System.Xml & HtmlAgilityPack XPath sinks.
    if matches!(m, "SelectNodes" | "SelectSingleNode") {
        return hit(
            "CWE-643",
            XPATH,
            "Tainted XPath expression reaches XmlNode/HtmlNode SelectNodes/SelectSingleNode.",
            SinkArgScope::Index(0),
        );
    }
    // System.Xml.Linq XPath extension methods (`XPathSelectElements`/`XPathSelectElement`/`XPathEvaluate`).
    if matches!(
        m,
        "XPathSelectElements" | "XPathSelectElement" | "XPathEvaluate"
    ) {
        let scope = if seg == "Extensions" {
            SinkArgScope::Index(1)
        } else {
            SinkArgScope::Index(0)
        };
        return hit(
            "CWE-643",
            XPATH,
            "Tainted XPath expression reaches System.Xml.Linq XPath extension.",
            scope,
        );
    }
    let is_nav = type_or_recv_is(recv_type, recv, &["XPathNavigator"])
        || lower_contains_any(seg, &["nav", "xpath"]);
    if matches!(m, "Select" | "Evaluate" | "Compile" | "Matches")
        && (is_nav || seg == "XPathExpression")
    {
        return hit(
            "CWE-643",
            XPATH,
            "Tainted XPath expression reaches XPathNavigator.Select/Evaluate.",
            SinkArgScope::Index(0),
        );
    }
    None
}

/// System.DirectoryServices, System.DirectoryServices.Protocols, Novell.Directory.Ldap,
/// System.Security.Cryptography, and BouncyCastle.Cryptography matchers.
pub(super) fn match_cs_ldap_crypto(
    func_txt: &str,
    m: &str,
    recv: &str,
    recv_type: Option<&str>,
    raw_args: &[&str],
) -> Option<FrameworkSinkHit> {
    const LDAP: &str = "otto.verifier.csharp.ldap-injection";
    const HASH: &str = "otto.verifier.csharp.weak-hash";
    const CIPHER: &str = "otto.verifier.csharp.weak-cipher";
    let seg = last_segment(recv);
    if is_ctor_of(func_txt, m, &["DirectorySearcher"]) {
        return hit(
            "CWE-90",
            LDAP,
            "Tainted LDAP filter reaches DirectorySearcher.",
            SinkArgScope::All,
        );
    }
    if is_ctor_of(func_txt, m, &["DirectoryEntry"]) {
        return hit(
            "CWE-90",
            LDAP,
            "Tainted LDAP path reaches DirectoryEntry.",
            SinkArgScope::Index(0),
        );
    }
    if is_ctor_of(func_txt, m, &["SearchRequest"]) {
        return hit(
            "CWE-90",
            LDAP,
            "Tainted LDAP base/filter reaches System.DirectoryServices.Protocols SearchRequest.",
            SinkArgScope::All,
        );
    }
    if m == "SendRequest"
        && (type_or_recv_is(recv_type, recv, &["LdapConnection"])
            || lower_contains_any(seg, &["ldap"]))
    {
        return hit(
            "CWE-90",
            LDAP,
            "Tainted LDAP request reaches System.DirectoryServices.Protocols LdapConnection.SendRequest.",
            SinkArgScope::Index(0),
        );
    }
    if matches!(m, "FindOne" | "FindAll")
        && (type_or_recv_is(recv_type, recv, &["DirectorySearcher"])
            || lower_contains_any(seg, &["search"]))
    {
        return hit(
            "CWE-90",
            LDAP,
            "DirectorySearcher with a tainted filter is executed.",
            SinkArgScope::Receiver,
        );
    }
    // Novell.Directory.Ldap (`ldapConnection.Search(base, scope, filter, ...)`).
    if matches!(m, "Search" | "SearchAsync")
        && (type_or_recv_is(recv_type, recv, &["LdapConnection", "ILdapConnection"])
            || lower_contains_any(seg, &["ldap"]))
    {
        return hit(
            "CWE-90",
            LDAP,
            "Tainted LDAP base/filter reaches Novell.Directory.Ldap Search.",
            SinkArgScope::FirstN(3),
        );
    }
    let weak_hash_owner = matches!(seg, "MD5" | "SHA1" | "MD5Cng" | "SHA1Cng");
    if weak_hash_owner && matches!(m, "Create" | "HashData" | "HashDataAsync") {
        return hit(
            "CWE-328",
            HASH,
            "Weak hash algorithm (MD5/SHA-1) used.",
            SinkArgScope::Unconditional,
        );
    }
    if m == "Create"
        && seg == "HashAlgorithm"
        && raw_any_contains(raw_args, &["\"MD5\"", "\"SHA1\"", "\"SHA-1\""])
    {
        return hit(
            "CWE-328",
            HASH,
            "Weak hash algorithm (MD5/SHA-1) requested by name.",
            SinkArgScope::Unconditional,
        );
    }
    if is_ctor_of(func_txt, m, WEAK_HASH_CTORS) {
        return hit(
            "CWE-328",
            HASH,
            "Weak hash algorithm (MD5/SHA-1/MD4) instantiated.",
            SinkArgScope::Unconditional,
        );
    }
    let weak_cipher_owner = matches!(seg, "DES" | "RC2" | "TripleDES");
    if (weak_cipher_owner && m == "Create")
        || is_ctor_of(func_txt, m, WEAK_CIPHER_CTORS)
        || matches!(m, "EncryptEcb" | "DecryptEcb")
        || (is_ctor_of(func_txt, m, &["RijndaelManaged", "AesManaged"])
            && raw_any_contains(raw_args, &["CipherMode.ECB"]))
    {
        return hit(
            "CWE-327",
            CIPHER,
            "Broken/weak cipher or ECB mode (DES/RC2/3DES/RC4/Blowfish/ECB) used.",
            SinkArgScope::Unconditional,
        );
    }
    None
}
