//! Input given to services, and secrets from a generator that can be guessed: each unsafe case has a
//! safe twin beside it.

use super::{analyze_poly_source, PolyLang};

fn cs(src: &str, cwe: &str) -> Vec<u64> {
    let mut lines: Vec<u64> = analyze_poly_source(PolyLang::CSharp, src, None, true)
        .unwrap_or_default()
        .iter()
        .flat_map(|(_, a)| &a.detected_sinks)
        .filter(|s| s.cwe == cwe)
        .map(|s| s.line)
        .collect();
    lines.sort_unstable();
    lines.dedup();
    lines
}

#[test]
fn a_posted_server_address_reaches_an_api_client() {
    let src = r#"using Microsoft.AspNetCore.Mvc;
public class IndexerController : Controller {
  private readonly IIndexerApi _api; private readonly IIndexerStore _store; private readonly ISettingsService<IndexerSettings> _settings;
  [HttpPost("a")] public Task<List<Profile>> A([FromBody] IndexerSettings settings) { return _api.GetProfiles(settings.ApiKey, settings.BaseUrl); }
  [HttpPost("b")] public async Task<bool> B([FromBody] IndexerSettings settings) { return await _api.Ping(settings.Host); }
  [HttpGet("c")] public async Task<List<Profile>> C() { var settings = await _settings.GetSettingsAsync(); return await _api.GetProfiles(settings.ApiKey, settings.BaseUrl); }
  [HttpPost("d")] public Task<Profile> D([FromBody] ProfileDto dto) { return _api.GetProfile(dto.Id, dto.Name, dto.ImageUrl); }
  [HttpPost("e")] public Task E([FromBody] IndexerSettings settings) { return _store.Save(settings.ApiKey, settings.BaseUrl); }
}"#;
    assert_eq!(cs(src, "CWE-918"), [4, 5]);
}

#[test]
fn a_posted_path_reaches_a_file_system_service() {
    let src = r#"using Microsoft.AspNetCore.Mvc;
public class FoldersController : ControllerBase {
  private readonly IFileSystem _fileSystem; private readonly IFolderStore _store; private readonly IAppPaths _paths;
  [HttpGet("a")] public IEnumerable<Entry> A([FromQuery] string path) { return _fileSystem.GetFileSystemEntries(path).Where(e => e.IsDirectory); }
  [HttpGet("b")] public IEnumerable<Entry> B([FromQuery] string path) { return _fileSystem.GetFileSystemEntries(_paths.Logs); }
  [HttpGet("c")] public string C([FromQuery] string path) { return _fileSystem.GetFileNameWithoutExtension(path); }
  [HttpGet("d")] public IEnumerable<Entry> D([FromQuery] string path) { return _store.GetFiles(path); }
}"#;
    assert_eq!(cs(src, "CWE-22"), [4]);
}

#[test]
fn secrets_from_a_random_that_can_be_guessed() {
    for source in [
        "class A { string GenerateSharingCode(long id) { Random rnd = new Random(); return id + rnd.Next(1, 1000).ToString(); } }",
        "class A { string MakeToken() { var r = new Random(); return new string(Enumerable.Repeat(Letters, 20).Select(s => s[r.Next(s.Length)]).ToArray()); } }",
        "class A { void Reset(User user) { user.ResetToken = new Random().Next(100000, 999999).ToString(); } }",
        "class A { void Send() { var otp = Random.Shared.Next(1000, 9999); Mail(otp); } }",
        "class A { private static readonly Random _random = new Random(); string CreatePassword() { return Letters[_random.Next(26)]; } }",
    ] {
        assert_eq!(cs(source, "CWE-338"), [1], "{source}");
    }
    for source in [
        "class A { string GenerateSharingCode(long id) { return id + RandomNumberGenerator.GetInt32(1, 1000).ToString(); } }",
        "class A { void Retry() { var jitter = Random.Shared.Next(0, 250); Wait(jitter); } }",
        "class A { string ReadToken() { Item item = list.Next(); return item.Text; } }",
        "class A { string Password() { return new Generator().Next(26); } }",
        "class A { int NextTokenCount() { return new Random().Next(5); } }",
        "class A { Color PickColorCode() { var rnd = new Random(); return Colors[rnd.Next(9)]; } }",
        "using Xunit;\nclass A { string CreateToken() { return new Random().Next().ToString(); } }",
    ] {
        assert!(cs(source, "CWE-338").is_empty(), "{source}");
    }
}

#[test]
fn a_weak_random_is_reported_where_it_is_made() {
    let src = "class A {\n  string InviteCode() {\n    var rnd = new Random();\n    var a = rnd.Next(9);\n    return a + \"-\" + rnd.Next(9);\n  }\n}";
    assert_eq!(cs(src, "CWE-338"), [3]);
}
