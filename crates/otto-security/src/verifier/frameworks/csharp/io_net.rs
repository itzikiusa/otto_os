//! OS command execution, filesystem / archive extraction (ZipSlip), and outbound HTTP /
//! network / browser SSRF sink matchers for C# / .NET.

use crate::verifier::eval::AbstractValue;
use crate::verifier::frameworks::{FrameworkSinkHit, SinkArgScope};

use super::helpers::{
    hit, is_ctor_of, is_fixed_host_url, is_http_client_receiver, last_segment, lower_contains_any,
    type_or_recv_is,
};

const RULE_CMD: &str = "otto.verifier.csharp.command-injection";
const RULE_PATH: &str = "otto.verifier.csharp.path-traversal";
const RULE_SSRF: &str = "otto.verifier.csharp.ssrf";

const FILE_PATH_METHODS: &[&str] = &[
    "ReadAllText",
    "ReadAllTextAsync",
    "ReadAllBytes",
    "ReadAllBytesAsync",
    "ReadAllLines",
    "ReadAllLinesAsync",
    "ReadLines",
    "WriteAllText",
    "WriteAllTextAsync",
    "WriteAllBytes",
    "WriteAllBytesAsync",
    "WriteAllLines",
    "AppendAllText",
    "AppendAllTextAsync",
    "AppendText",
    "Open",
    "OpenRead",
    "OpenWrite",
    "OpenText",
    "Create",
    "CreateText",
    "Delete",
];

const HTTP_CLIENT_METHODS: &[&str] = &[
    "GetAsync",
    "GetStringAsync",
    "GetByteArrayAsync",
    "GetStreamAsync",
    "GetFromJsonAsync",
    "GetJsonAsync",
    "PostAsync",
    "PostAsJsonAsync",
    "PostJsonAsync",
    "PutAsync",
    "PutAsJsonAsync",
    "PutJsonAsync",
    "PatchAsync",
    "DeleteAsync",
];

const WEB_CLIENT_METHODS: &[&str] = &[
    "DownloadString",
    "DownloadStringTaskAsync",
    "DownloadData",
    "DownloadDataTaskAsync",
    "DownloadFile",
    "DownloadFileTaskAsync",
    "OpenRead",
    "OpenReadTaskAsync",
    "UploadString",
    "UploadData",
    "UploadValues",
];

/// Matches process/shell, filesystem/archive, and outbound network/HTTP/browser SSRF sinks.
pub(super) fn match_cs_io_net(
    func_txt: &str,
    m: &str,
    recv: &str,
    recv_type: Option<&str>,
    args: &[AbstractValue],
    raw_args: &[&str],
) -> Option<FrameworkSinkHit> {
    match_cs_proc_fs(func_txt, m, recv, recv_type)
        .or_else(|| match_cs_http_net(func_txt, m, recv, recv_type, args, raw_args))
}

/// System.Diagnostics.Process, CliWrap, MedallionShell, SimpleExec, SSH.NET, PowerShell,
/// System.IO, System.IO.Compression (ZipSlip), and SharpCompress (ZipSlip).
fn match_cs_proc_fs(
    func_txt: &str,
    m: &str,
    recv: &str,
    recv_type: Option<&str>,
) -> Option<FrameworkSinkHit> {
    let seg = last_segment(recv);
    if m == "Start" && seg == "Process" {
        return hit(
            "CWE-78",
            RULE_CMD,
            "Tainted command reaches System.Diagnostics.Process.Start.",
            SinkArgScope::All,
        );
    }
    if is_ctor_of(func_txt, m, &["ProcessStartInfo"]) {
        return hit(
            "CWE-78",
            RULE_CMD,
            "Tainted command reaches ProcessStartInfo.",
            SinkArgScope::All,
        );
    }
    // CliWrap `Cli.Wrap(target)`.
    if m == "Wrap" && seg == "Cli" {
        return hit(
            "CWE-78",
            RULE_CMD,
            "Tainted executable reaches CliWrap Cli.Wrap.",
            SinkArgScope::Index(0),
        );
    }
    // MedallionShell & SimpleExec (`Command.Run`, `Command.RunAsync`, `Command.ReadAsync`).
    if matches!(m, "Run" | "RunAsync" | "ReadAsync") && seg == "Command" {
        return hit(
            "CWE-78",
            RULE_CMD,
            "Tainted command reaches MedallionShell/SimpleExec Command.Run.",
            SinkArgScope::All,
        );
    }
    // SSH.NET (`sshClient.RunCommand(cmd)` / `CreateCommand(cmd)`).
    if matches!(m, "RunCommand" | "CreateCommand")
        && (type_or_recv_is(recv_type, recv, &["SshClient", "ISshClient"])
            || lower_contains_any(seg, &["ssh"]))
    {
        return hit(
            "CWE-78",
            RULE_CMD,
            "Tainted command reaches SSH.NET SshClient.RunCommand.",
            SinkArgScope::Index(0),
        );
    }
    // SSH.NET SFTP file operations (`sftpClient.OpenRead`/`DownloadFile`/`UploadFile`/`DeleteFile`).
    if matches!(
        m,
        "OpenRead" | "OpenWrite" | "DownloadFile" | "UploadFile" | "DeleteFile" | "ReadAllText"
    ) && (type_or_recv_is(recv_type, recv, &["SftpClient", "ISftpClient"])
        || lower_contains_any(seg, &["sftp"]))
    {
        return hit(
            "CWE-22",
            RULE_PATH,
            "Tainted remote path reaches SSH.NET SftpClient file operation.",
            SinkArgScope::Index(0),
        );
    }
    // System.Management.Automation (`PowerShell.AddScript` / `AddCommand`).
    if matches!(m, "AddScript" | "AddCommand")
        && (type_or_recv_is(recv_type, recv, &["PowerShell"])
            || lower_contains_any(seg, &["powershell", "ps"]))
    {
        return hit(
            "CWE-78",
            RULE_CMD,
            "Tainted script/command reaches PowerShell.AddScript/AddCommand.",
            SinkArgScope::Index(0),
        );
    }
    if seg == "File" || seg == "Directory" {
        let multi_path = matches!(m, "Copy" | "Move" | "Replace");
        let dir_search = seg == "Directory"
            && matches!(
                m,
                "GetFiles" | "GetDirectories" | "EnumerateFiles" | "EnumerateDirectories"
            );
        let dir_op = seg == "Directory" && matches!(m, "Delete" | "CreateDirectory");
        if multi_path || dir_search {
            return hit(
                "CWE-22",
                RULE_PATH,
                "Tainted path reaches System.IO copy/move/search.",
                SinkArgScope::All,
            );
        }
        if dir_op || (seg == "File" && FILE_PATH_METHODS.contains(&m)) {
            return hit(
                "CWE-22",
                RULE_PATH,
                "Tainted path reaches System.IO file API.",
                SinkArgScope::Index(0),
            );
        }
        return None;
    }
    if is_ctor_of(func_txt, m, &["FileStream", "FileInfo", "DirectoryInfo"]) {
        return hit(
            "CWE-22",
            RULE_PATH,
            "Tainted path reaches System.IO stream/info constructor.",
            SinkArgScope::Index(0),
        );
    }
    // System.IO.Compression (`ZipFile.ExtractToDirectory` / `ZipArchiveEntry.ExtractToFile`) ZipSlip.
    if m == "ExtractToDirectory" && seg == "ZipFile" {
        return hit(
            "CWE-22",
            RULE_PATH,
            "Tainted archive/destination path reaches ZipFile.ExtractToDirectory (ZipSlip).",
            SinkArgScope::All,
        );
    }
    if m == "ExtractToFile" {
        return hit(
            "CWE-22",
            RULE_PATH,
            "Tainted destination path reaches ZipFileExtensions.ExtractToFile (ZipSlip).",
            SinkArgScope::Index(0),
        );
    }
    // SharpCompress (`IArchive.WriteToDirectory` / `IReader.WriteEntryToDirectory`/`WriteEntryToFile`).
    if matches!(
        m,
        "WriteToDirectory" | "WriteEntryToDirectory" | "WriteEntryToFile"
    ) {
        return hit(
            "CWE-22",
            RULE_PATH,
            "Tainted destination path reaches SharpCompress archive extraction (ZipSlip).",
            SinkArgScope::Index(0),
        );
    }
    None
}

/// Outbound HTTP, RPC, proxy, socket/DNS, and headless browser SSRF matchers (CWE-918).
fn match_cs_http_net(
    func_txt: &str,
    m: &str,
    recv: &str,
    recv_type: Option<&str>,
    args: &[AbstractValue],
    raw_args: &[&str],
) -> Option<FrameworkSinkHit> {
    let seg = last_segment(recv);
    let has_args = !args.is_empty() || !raw_args.is_empty();
    if is_http_client_receiver(recv_type, recv)
        && (HTTP_CLIENT_METHODS.contains(&m) || WEB_CLIENT_METHODS.contains(&m))
        && !is_fixed_host_url(raw_args.first())
    {
        return hit(
            "CWE-918",
            RULE_SSRF,
            "Tainted URL reaches an outbound HttpClient/WebClient/Flurl request.",
            SinkArgScope::Index(0),
        );
    }
    // Flurl `flurlClient.Request(url)` / `new FlurlRequest(url)` / `new FlurlClient(url)`.
    if m == "Request"
        && (type_or_recv_is(recv_type, recv, &["FlurlClient", "IFlurlClient"])
            || lower_contains_any(seg, &["flurl"]))
        && !is_fixed_host_url(raw_args.first())
    {
        return hit(
            "CWE-918",
            RULE_SSRF,
            "Tainted URL reaches FlurlClient.Request.",
            SinkArgScope::Index(0),
        );
    }
    if matches!(m, "Create" | "CreateHttp")
        && matches!(seg, "WebRequest" | "HttpWebRequest")
        && !is_fixed_host_url(raw_args.first())
    {
        return hit(
            "CWE-918",
            RULE_SSRF,
            "Tainted URL reaches WebRequest.Create.",
            SinkArgScope::Index(0),
        );
    }
    // Refit `RestService.For<IApi>(url)`.
    if m == "For" && seg == "RestService" && !is_fixed_host_url(raw_args.first()) {
        return hit(
            "CWE-918",
            RULE_SSRF,
            "Tainted base URL reaches Refit RestService.For.",
            SinkArgScope::Index(0),
        );
    }
    // YARP `IHttpForwarder.SendAsync(httpContext, destinationPrefix, httpClient, ...)`.
    if m == "SendAsync"
        && (type_or_recv_is(recv_type, recv, &["IHttpForwarder", "HttpForwarder"])
            || lower_contains_any(seg, &["forwarder", "yarp"]))
        && !is_fixed_host_url(raw_args.get(1))
    {
        return hit(
            "CWE-918",
            RULE_SSRF,
            "Tainted destination URL reaches YARP HttpForwarder.SendAsync.",
            SinkArgScope::Index(1),
        );
    }
    // SignalR client `HubConnectionBuilder.WithUrl(url)`.
    if m == "WithUrl"
        && (type_or_recv_is(recv_type, recv, &["HubConnectionBuilder"])
            || lower_contains_any(recv, &["hubconnection"]))
        && !is_fixed_host_url(raw_args.first())
    {
        return hit(
            "CWE-918",
            RULE_SSRF,
            "Tainted URL reaches SignalR HubConnectionBuilder.WithUrl.",
            SinkArgScope::Index(0),
        );
    }
    // Grpc.Net.Client `GrpcChannel.ForAddress(url)`.
    if m == "ForAddress" && seg == "GrpcChannel" && !is_fixed_host_url(raw_args.first()) {
        return hit(
            "CWE-918",
            RULE_SSRF,
            "Tainted address reaches GrpcChannel.ForAddress.",
            SinkArgScope::Index(0),
        );
    }
    // System.Net.Dns (`GetHostEntry` / `GetHostAddresses`) & System.Net.Sockets (`TcpClient.Connect`).
    if matches!(
        m,
        "GetHostEntry" | "GetHostEntryAsync" | "GetHostAddresses" | "GetHostAddressesAsync"
    ) && seg == "Dns"
    {
        return hit(
            "CWE-918",
            RULE_SSRF,
            "Tainted host reaches System.Net.Dns resolution.",
            SinkArgScope::Index(0),
        );
    }
    if matches!(m, "Connect" | "ConnectAsync")
        && (type_or_recv_is(recv_type, recv, &["TcpClient", "Socket", "UdpClient"])
            || lower_contains_any(seg, &["tcpclient", "socket", "udpclient"]))
    {
        return hit(
            "CWE-918",
            RULE_SSRF,
            "Tainted host reaches System.Net.Sockets Connect.",
            SinkArgScope::Index(0),
        );
    }
    // Playwright.NET (`page.GotoAsync`) / PuppeteerSharp (`page.GoToAsync`).
    if matches!(m, "GotoAsync" | "GoToAsync") && !is_fixed_host_url(raw_args.first()) {
        return hit(
            "CWE-918",
            RULE_SSRF,
            "Tainted URL reaches Playwright/PuppeteerSharp page navigation.",
            SinkArgScope::Index(0),
        );
    }
    // AngleSharp (`BrowsingContext.OpenAsync(url)`).
    if m == "OpenAsync"
        && (type_or_recv_is(recv_type, recv, &["IBrowsingContext", "BrowsingContext"])
            || lower_contains_any(seg, &["browsingcontext", "anglesharp"]))
        && !is_fixed_host_url(raw_args.first())
    {
        return hit(
            "CWE-918",
            RULE_SSRF,
            "Tainted URL reaches AngleSharp BrowsingContext.OpenAsync.",
            SinkArgScope::Index(0),
        );
    }
    // HtmlAgilityPack (`HtmlWeb.Load(url)` / `LoadFromWebAsync(url)`).
    if matches!(m, "Load" | "LoadFromWebAsync")
        && (type_or_recv_is(recv_type, recv, &["HtmlWeb"]) || lower_contains_any(seg, &["htmlweb"]))
        && !is_fixed_host_url(raw_args.first())
    {
        return hit(
            "CWE-918",
            RULE_SSRF,
            "Tainted URL reaches HtmlAgilityPack HtmlWeb.Load.",
            SinkArgScope::Index(0),
        );
    }
    // The method and the body do not choose the server. `RequestUri` is a property sink.
    if is_ctor_of(func_txt, m, &["HttpRequestMessage"])
        && raw_args.len() > 1
        && !is_fixed_host_url(raw_args.get(1))
    {
        return hit(
            "CWE-918",
            RULE_SSRF,
            "Tainted URL reaches HttpRequestMessage.",
            SinkArgScope::Index(1),
        );
    }
    if is_ctor_of(
        func_txt,
        m,
        &[
            "RestClient",
            "RestRequest",
            "FlurlRequest",
            "FlurlClient",
            "GraphQLHttpClient",
            "EndpointAddress",
            "TcpClient",
        ],
    ) && has_args
        && !is_fixed_host_url(raw_args.first())
    {
        return hit(
            "CWE-918",
            RULE_SSRF,
            "Tainted URL/host reaches outbound HTTP/RPC/socket client constructor.",
            SinkArgScope::Index(0),
        );
    }
    None
}
