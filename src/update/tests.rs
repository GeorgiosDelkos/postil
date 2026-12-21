use super::*;
use crate::testing::TempDir;

const TEAM: &str = "ABCDE12345";

fn developer_id(team: &str) -> String {
    format!(
        "Executable=/Applications/Postil.app/Contents/MacOS/postil\n\
         Identifier={BUNDLE_ID}\n\
         Authority=Developer ID Application: Someone ({team})\n\
         Authority=Developer ID Certification Authority\n\
         Authority=Apple Root CA\n\
         TeamIdentifier={team}\n"
    )
}

const AD_HOC: &str = "Identifier=postil\nSignature=adhoc\nTeamIdentifier=not set\n";

fn hex(digest: &Digest) -> String {
    use std::fmt::Write as _;
    digest.iter().fold(String::new(), |mut text, byte| {
        write!(text, "{byte:02x}").unwrap();
        text
    })
}

fn release_json(tag: &str, assets: &[(&str, &str)]) -> Vec<u8> {
    let assets: Vec<_> = assets
        .iter()
        .map(|(name, url)| serde_json::json!({ "name": name, "browser_download_url": url }))
        .collect();
    serde_json::to_vec(&serde_json::json!({
        "tag_name": tag,
        "draft": false,
        "prerelease": false,
        "body": "What is new",
        "assets": assets,
    }))
    .unwrap()
}

/// GitHub's reply for a release of `tag` with the zip and the checksum list where they belong.
fn good_release(tag: &str) -> Vec<u8> {
    let zip = format!("Postil-{tag}-macos-arm64.zip");
    release_json(
        tag,
        &[
            (&zip, &format!("{DOWNLOADS}{tag}/{zip}")),
            (SUMS, &format!("{DOWNLOADS}{tag}/{SUMS}")),
        ],
    )
}

/// What a test's `ditto` unpacks.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Unpack {
    /// `Postil.app`, as a release holds it.
    App,
    /// A link named `Postil.app`, to an app elsewhere.
    Link,
    /// `Postil.app`, and a file beside it.
    Extra,
}

/// The outside world, scripted: GitHub's replies, and what each tool says of an app.
struct Fake {
    /// GitHub's reply to the latest release; `None` is a 404.
    latest: Option<Vec<u8>>,
    /// Whether GitHub can be reached at all.
    online: bool,
    sums: String,
    zip: Vec<u8>,
    unpack: Unpack,
    /// The installed bundle, whose signature is `host_signature`.
    host: PathBuf,
    host_signature: String,
    /// What `codesign --display` says of the download.
    signature: String,
    /// Whether `codesign --verify` accepts the download.
    verifies: bool,
    /// Whether `spctl` can run, and what it then says.
    gatekeeper: Option<(bool, &'static str)>,
    version: &'static str,
    calls: Mutex<Vec<String>>,
    trashed: Mutex<Vec<PathBuf>>,
    relaunched: Mutex<Vec<PathBuf>>,
}

impl Fake {
    /// A world in which version 0.2.0 is published and passes every check, for a signed app
    /// installed at `host`.
    fn new(host: &Path) -> Self {
        let zip = b"the zip".to_vec();
        Self {
            latest: Some(good_release("v0.2.0")),
            online: true,
            sums: format!("{}  Postil-v0.2.0-macos-arm64.zip\n", hex(&sha256(&zip))),
            zip,
            unpack: Unpack::App,
            host: host.to_owned(),
            host_signature: developer_id(TEAM),
            signature: developer_id(TEAM),
            verifies: true,
            gatekeeper: Some((true, "accepted\nsource=Notarized Developer ID")),
            version: "0.2.0\n",
            calls: Mutex::new(Vec::new()),
            trashed: Mutex::new(Vec::new()),
            relaunched: Mutex::new(Vec::new()),
        }
    }

    fn ran(&self, program: &str) -> usize {
        let calls = lock(&self.calls);
        calls
            .iter()
            .filter(|call| call.starts_with(program))
            .count()
    }

    fn downloaded(&self) -> bool {
        lock(&self.calls)
            .iter()
            .any(|call| call.contains("--output"))
    }
}

#[expect(
    clippy::unnecessary_wraps,
    reason = "a tool's result, as `Tools::run` gives it"
)]
fn out(ok: bool, stdout: &[u8], stderr: &str) -> Result<Ran, String> {
    Ok(Ran {
        ok,
        stdout: stdout.to_vec(),
        stderr: stderr.to_owned(),
        cut: false,
    })
}

impl Tools for std::sync::Arc<Fake> {
    fn run(&self, program: &str, args: &[OsString], _: Duration, _: usize) -> Result<Ran, String> {
        let args: Vec<String> = args
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        lock(&self.calls).push(format!("{program} {}", args.join(" ")));

        let last = args.last().unwrap().as_str();
        let of_host = Path::new(last) == self.host;

        match program {
            CURL if !self.online => out(false, b"", "curl: (6) Could not resolve host"),
            CURL if last == LATEST => match &self.latest {
                Some(json) => out(true, json, ""),
                None => out(
                    false,
                    b"",
                    "curl: (22) The requested URL returned error: 404",
                ),
            },
            CURL if last.ends_with(SUMS) => out(true, self.sums.as_bytes(), ""),
            CURL => {
                let at = args.iter().position(|arg| arg == "--output").unwrap();
                fs::write(&args[at + 1], &self.zip).unwrap();
                out(true, b"", "")
            }
            DITTO => {
                let into = Path::new(last);
                let app = if self.unpack == Unpack::Link {
                    into.with_file_name("elsewhere.app")
                } else {
                    into.join("Postil.app")
                };

                fs::create_dir_all(into).unwrap();
                fs::create_dir_all(app.join("Contents")).unwrap();
                fs::write(app.join("Contents/Info.plist"), "new").unwrap();
                match self.unpack {
                    Unpack::App => {}
                    Unpack::Link => {
                        std::os::unix::fs::symlink(&app, into.join("Postil.app")).unwrap();
                    }
                    Unpack::Extra => fs::write(into.join("extra"), "more").unwrap(),
                }

                out(true, b"", "")
            }
            CODESIGN if args[0] == "--display" => {
                let shown = if of_host {
                    &self.host_signature
                } else {
                    &self.signature
                };
                out(true, b"", shown)
            }
            CODESIGN => {
                assert!(
                    args.contains(&format!("-R={}", requirement(TEAM))),
                    "{args:?}"
                );
                assert_eq!(args.contains(&"--deep".to_owned()), !of_host, "{args:?}");
                out(of_host || self.verifies, b"", "")
            }
            SPCTL => match self.gatekeeper {
                Some((ok, said)) => out(ok, b"", said),
                None => Err("spctl could not be started".to_owned()),
            },
            PLUTIL => out(true, self.version.as_bytes(), ""),
            other => panic!("unexpected tool {other}"),
        }
    }

    fn trash(&self, path: &Path) -> io::Result<()> {
        lock(&self.trashed).push(path.to_owned());
        fs::remove_dir_all(path)
    }

    fn relaunch(&self, bundle: &Path) -> io::Result<()> {
        lock(&self.relaunched).push(bundle.to_owned());
        Ok(())
    }
}

/// An installed app in a folder of its own, the updater of version 0.1.0 running from it,
/// and the world `change` made of the default one.
struct Installed {
    dir: TempDir,
    fake: std::sync::Arc<Fake>,
    updater: Updater,
}

impl Installed {
    fn new(name: &str, change: impl FnOnce(&mut Fake)) -> Self {
        let dir = TempDir::new(name);

        // The temporary directory is behind a link on macOS; the updater follows links.
        let root = fs::canonicalize(dir.path()).unwrap();
        let bundle = root.join("Applications/Postil.app");
        fs::create_dir_all(bundle.join("Contents/MacOS")).unwrap();
        fs::write(bundle.join("Contents/Info.plist"), "old").unwrap();

        let mut fake = Fake::new(&bundle);
        change(&mut fake);
        let fake = std::sync::Arc::new(fake);
        let updater = Updater::of(
            Box::new(std::sync::Arc::clone(&fake)),
            Some(root.join("update.json")),
            Some(bundle.join("Contents/MacOS/postil")),
            "aarch64",
            "0.1.0",
        );

        Self { dir, fake, updater }
    }

    fn bundle(&self) -> PathBuf {
        self.fake.host.clone()
    }

    /// What the installed app's Info.plist holds: "old", or "new" once updated.
    fn installed(&self) -> String {
        fs::read_to_string(self.bundle().join("Contents/Info.plist")).unwrap()
    }

    /// What is beside the installed app: nothing, when an install cleaned up.
    fn beside(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(self.bundle().parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    /// Checks, expects an offer that can be installed, and installs it.
    fn check_and_install(&self) -> Result<UpdateView, String> {
        let view = self.updater.check(Asked::Manual, 1000).unwrap();
        assert!(view.update.unwrap().can_install);
        self.updater.install()
    }

    /// An install that must be refused with `why`, leaving the old app and nothing else.
    fn refused(&self, why: &str) {
        let error = self.check_and_install().unwrap_err();
        assert!(error.contains(why), "{error}");

        assert_eq!(self.installed(), "old");
        assert_eq!(self.beside(), ["Postil.app"]);
        assert!(lock(&self.fake.trashed).is_empty());
        assert!(self.updater.relaunch().is_err());
        // The folder is kept until here.
        assert!(self.dir.path().exists());
    }
}

#[test]
fn versions_are_three_plain_numbers_and_compare_as_numbers() {
    let v = |text| Version::parse(text).unwrap();
    assert!(v("0.10.0") > v("0.9.9"));
    assert!(v("1.0.0") > v("0.99.99"));
    assert!(v("1.2.4") > v("1.2.3"));
    assert_eq!(v("1.2.3"), Version::from_tag("v1.2.3").unwrap());
    assert_eq!(v("10.20.30").to_string(), "10.20.30");

    for not_one in [
        "",
        "1",
        "1.2",
        "1.2.3.4",
        "1.2.x",
        "1.2.-3",
        "1.2.+3",
        "01.2.3",
        "1.2.3-rc.1",
        "1.2.3+build",
        " 1.2.3",
        "1.2.3 ",
        "1..3",
        "1.2.9999999999",
        "v1.2.3",
    ] {
        assert_eq!(Version::parse(not_one), None, "{not_one:?}");
    }

    for not_a_tag in ["1.2.3", "V1.2.3", "v1.2.3-beta", "vv1.2.3", "latest"] {
        assert_eq!(Version::from_tag(not_a_tag), None, "{not_a_tag:?}");
    }

    assert!(
        Version::parse(env!("CARGO_PKG_VERSION")).is_some(),
        "the app's own version must be X.Y.Z, or no release is ever newer"
    );
}

#[test]
fn a_release_is_read_and_drafts_prereleases_and_odd_tags_are_refused() {
    let release = parse_release(&good_release("v1.2.3")).unwrap();
    assert_eq!(release.version, Version::parse("1.2.3").unwrap());
    assert_eq!(release.notes, "What is new");
    assert_eq!(release.page(), format!("{RELEASE_PAGES}v1.2.3"));

    let with = |change: fn(&mut serde_json::Value)| {
        let mut json: serde_json::Value = serde_json::from_slice(&good_release("v1.2.3")).unwrap();
        change(&mut json);
        parse_release(&serde_json::to_vec(&json).unwrap())
    };

    assert!(with(|json| json["draft"] = true.into()).is_err());
    assert!(with(|json| json["prerelease"] = true.into()).is_err());
    assert!(with(|json| json["tag_name"] = "v1.2.3-rc.1".into()).is_err());
    assert!(with(|json| json["tag_name"] = "v1.2.3/../../x".into()).is_err());
    assert!(with(|json| json["tag_name"] = 3.into()).is_err());

    // No notes and no assets is still a release: one to tell about, not to install.
    let bare = with(|json| {
        json["body"] = serde_json::Value::Null;
        json.as_object_mut().unwrap().remove("assets");
    })
    .unwrap();
    assert_eq!(bare.notes, "");
    assert!(downloads(&bare, "aarch64").is_err());
    assert!(parse_release(b"<html>rate limited</html>").is_err());

    let long = with(|json| json["body"] = "é".repeat(MAX_NOTES + 5).into()).unwrap();
    assert_eq!(long.notes.chars().count(), MAX_NOTES);
}

#[test]
fn downloads_come_only_from_the_release_s_own_https_address() {
    let zip = "Postil-v1.2.3-macos-arm64.zip";
    let good = parse_release(&good_release("v1.2.3")).unwrap();
    let files = downloads(&good, "aarch64").unwrap();
    assert_eq!(files.zip, format!("{DOWNLOADS}v1.2.3/{zip}"));
    assert_eq!(files.sums, format!("{DOWNLOADS}v1.2.3/{SUMS}"));
    assert_eq!(files.zip_name, zip);
    assert!(
        downloads(&good, "x86_64").is_err(),
        "an Intel Mac must not install the Apple Silicon build"
    );

    let sums_at = format!("{DOWNLOADS}v1.2.3/{SUMS}");
    for bad in [
        format!("http://github.com/GeorgiosDelkos/postil/releases/download/v1.2.3/{zip}"),
        format!(
            "https://github.com.evil.example/GeorgiosDelkos/postil/releases/download/v1.2.3/{zip}"
        ),
        format!("https://evil.example/GeorgiosDelkos/postil/releases/download/v1.2.3/{zip}"),
        format!("https://github.com/Someone/postil/releases/download/v1.2.3/{zip}"),
        format!("https://github.com/GeorgiosDelkos/other/releases/download/v1.2.3/{zip}"),
        format!("{DOWNLOADS}v1.2.2/{zip}"),
        format!("{DOWNLOADS}v1.2.3/../v1.2.2/{zip}"),
        format!("{DOWNLOADS}v1.2.3/{zip}?x=1"),
        format!("https://user@github.com/GeorgiosDelkos/postil/releases/download/v1.2.3/{zip}"),
        String::new(),
    ] {
        let json = release_json("v1.2.3", &[(zip, &bad), (SUMS, &sums_at)]);
        let release = parse_release(&json).unwrap();
        assert!(downloads(&release, "aarch64").is_err(), "{bad}");
    }
    // A release without the checksum list is not installed, and neither is one whose list
    // is elsewhere.
    let zip_at = format!("{DOWNLOADS}v1.2.3/{zip}");
    let json = release_json("v1.2.3", &[(zip, &zip_at)]);
    assert!(downloads(&parse_release(&json).unwrap(), "aarch64").is_err());

    let json = release_json(
        "v1.2.3",
        &[
            (zip, &zip_at),
            (SUMS, "https://evil.example/SHA256SUMS.txt"),
        ],
    );
    assert!(downloads(&parse_release(&json).unwrap(), "aarch64").is_err());
}

#[test]
fn curl_is_sent_to_the_two_origins_only_over_https_and_says_nothing_of_the_user() {
    let args = curl(LATEST, 30, 1).unwrap();
    assert_eq!(
        args[0], "--disable",
        "curl reads ~/.curlrc unless told first"
    );
    let text: Vec<String> = args
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let text = text.join(" ");
    assert!(
        text.contains("--proto =https --proto-redir =https"),
        "{text}"
    );
    assert!(text.contains("--fail"), "{text}");

    let agent = format!("--user-agent postil/{}", env!("CARGO_PKG_VERSION"));
    assert!(text.contains(&agent), "{text}");

    assert!(curl(&format!("{DOWNLOADS}v1.2.3/x.zip"), 30, 1).is_ok());
    for elsewhere in [
        "https://api.github.com/repos/Someone/postil/releases/latest",
        "http://github.com/GeorgiosDelkos/postil/releases/download/v1/x",
        "https://example.com/",
        "file:///etc/passwd",
        "--output",
    ] {
        assert!(curl(elsewhere, 30, 1).is_err(), "{elsewhere}");
    }
}

#[test]
fn sha_256_gives_the_standard_s_digests() {
    // FIPS 180-4's examples, and the empty message.
    for (message, digest) in [
        (
            "",
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
        ),
        (
            "abc",
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        ),
        (
            "abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq",
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1",
        ),
        (
            "abcdefghbcdefghicdefghijdefghijkefghijklfghijklmghijklmnhijklmnoijklmnopjklmnopqklmnopqrlmnopqrsmnopqrstnopqrstu",
            "cf5b16a778af8380036ce59e7b0492370b249b11e8f07a51afac45037afee9d1",
        ),
    ] {
        assert_eq!(hex(&sha256(message.as_bytes())), digest, "{message:?}");
    }

    // As `shasum -a 256` gives them, for lengths on each side of where the padding takes one
    // block more: 55 and 56 bytes, and a block later.
    for (length, digest) in [
        (
            55,
            "9f4390f8d30c2dd92ec9f095b65e2b9ae9b0a925a5258e241c9f1e910f734318",
        ),
        (
            63,
            "7d3e74a05d7db15bce4ad9ec0658ea98e3f06eeecf16b4c6fff2da457ddc2f34",
        ),
        (
            64,
            "ffe054fe7ae0cb6dc65c3af9b61d5209f439851db43d0ba5997337df154668eb",
        ),
        (
            119,
            "31eba51c313a5c08226adf18d4a359cfdfd8d2e816b13f4af952f7ea6584dcfb",
        ),
        (
            120,
            "2f3d335432c70b580af0e8e1b3674a7c020d683aa5f73aaaedfdc55af904c21c",
        ),
    ] {
        assert_eq!(hex(&sha256(&vec![b'a'; length])), digest, "{length}");
    }

    let million = vec![b'a'; 1_000_000];
    let digest = "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0";
    assert_eq!(hex(&sha256(&million)), digest);

    // Fed in pieces of every size around a block, the digest is the same.
    for piece in [1, 55, 56, 63, 64, 65, 119] {
        let mut hash = Sha256::new();
        for part in million[..1000].chunks(piece) {
            hash.update(part);
        }
        assert_eq!(hash.finish(), sha256(&million[..1000]), "{piece}");
    }
}

#[test]
fn the_checksum_list_must_name_the_file_once_with_a_whole_digest() {
    let a = "a".repeat(64);
    let b = "B".repeat(64);
    let sums = format!("{a}  Postil-v1.zip\n{b} *other.zip\n\nnot a line\n");

    assert_eq!(checksum_for(&sums, "Postil-v1.zip").unwrap(), [0xaa; 32]);
    assert_eq!(checksum_for(&sums, "other.zip").unwrap(), [0xbb; 32]);
    assert!(checksum_for(&sums, "missing.zip").is_err());
    assert!(
        checksum_for(&sums, "v1.zip").is_err(),
        "a name's end is not the name"
    );
    assert!(checksum_for("", "Postil-v1.zip").is_err());

    // A list saved with Windows' line ends reads the same.
    let crlf = format!("{a}  Postil-v1.zip\r\n{b} *other.zip\r\n");
    assert_eq!(checksum_for(&crlf, "Postil-v1.zip").unwrap(), [0xaa; 32]);
    assert_eq!(checksum_for(&crlf, "other.zip").unwrap(), [0xbb; 32]);

    let twice = format!("{a}  Postil-v1.zip\n{b}  Postil-v1.zip\n");
    assert!(checksum_for(&twice, "Postil-v1.zip").is_err());

    for digest in [&a[..63], &format!("{a}a"), &format!("{}g", &a[..63]), ""] {
        let sums = format!("{digest}  Postil-v1.zip\n");
        assert!(checksum_for(&sums, "Postil-v1.zip").is_err(), "{digest:?}");
    }
}

#[test]
fn a_file_is_held_to_its_digest() {
    let dir = TempDir::new("update-digest");
    let file = dir.path().join("a.zip");
    fs::write(&file, b"abc").unwrap();
    let digest = sha256(b"abc");

    assert_eq!(check_digest(&file, &digest), Ok(()));

    fs::write(&file, b"abd").unwrap();
    assert!(check_digest(&file, &digest).is_err());
    assert!(check_digest(&dir.path().join("none.zip"), &digest).is_err());
}

#[test]
fn only_a_developer_id_signature_of_postil_names_a_team() {
    let signature = parse_signature(&developer_id(TEAM));
    assert_eq!(signature.identifier.as_deref(), Some(BUNDLE_ID));
    assert_eq!(
        signature.authority.as_deref(),
        Some("Developer ID Application: Someone (ABCDE12345)")
    );
    assert_eq!(developer_team(&signature), Some(TEAM));

    assert_eq!(developer_team(&parse_signature(AD_HOC)), None);
    assert_eq!(developer_team(&parse_signature("")), None);
    assert_eq!(
        developer_team(&parse_signature(
            "postil.app: code object is not signed at all"
        )),
        None
    );

    let other_app = developer_id(TEAM).replace(BUNDLE_ID, "com.example.other");
    assert_eq!(developer_team(&parse_signature(&other_app)), None);
    let development = developer_id(TEAM).replace("Developer ID Application", "Apple Development");
    assert_eq!(developer_team(&parse_signature(&development)), None);

    // The leaf is the first authority: a later line cannot stand in for it.
    let late = format!("Authority=Apple Development: X\n{}", developer_id(TEAM));
    assert_eq!(developer_team(&parse_signature(&late)), None);

    for team in [
        "not set",
        "",
        "abcde12345",
        "ABCDE1234",
        "ABCDE123456",
        "ABCDE\"2345",
    ] {
        assert!(!is_team_id(team), "{team:?}");
        assert_eq!(developer_team(&parse_signature(&developer_id(team))), None);
    }
}

#[test]
fn an_update_may_be_installed_only_when_every_check_holds() {
    let version = Version::parse("0.2.0").unwrap();
    let good = || Evidence {
        signed: true,
        signature: parse_signature(&developer_id(TEAM)),
        gatekeeper: Some("accepted\nsource=Notarized Developer ID".to_owned()),
        version: Some("0.2.0\n".to_owned()),
    };
    assert_eq!(may_install(&good(), TEAM, version), Ok(()));

    let refused = |change: fn(&mut Evidence)| {
        let mut evidence = good();
        change(&mut evidence);
        may_install(&evidence, TEAM, version).is_err()
    };
    assert!(refused(|evidence| evidence.signed = false));
    assert!(refused(|evidence| {
        evidence.signature = parse_signature(&developer_id("ZZZZZ99999"));
    }));
    assert!(refused(
        |evidence| evidence.signature = parse_signature(AD_HOC)
    ));
    assert!(refused(|evidence| evidence.signature = Signature::default()));
    assert!(refused(|evidence| evidence.gatekeeper = None));
    assert!(refused(|evidence| {
        evidence.gatekeeper = Some("accepted\nsource=Developer ID".to_owned());
    }));
    assert!(refused(|evidence| evidence.version = None));
    assert!(refused(
        |evidence| evidence.version = Some("0.1.9".to_owned())
    ));

    // A running app without a team holds an update to nothing, so nothing passes.
    assert!(may_install(&good(), "not set", version).is_err());
    assert!(may_install(&good(), "", version).is_err());
    assert!(may_install(&Evidence::default(), TEAM, version).is_err());
}

#[test]
fn the_bundle_is_found_from_the_program_inside_it() {
    let bundle = |exe: &str| bundle_of(Path::new(exe));
    assert_eq!(
        bundle("/Applications/Postil.app/Contents/MacOS/postil"),
        Some(PathBuf::from("/Applications/Postil.app"))
    );
    assert_eq!(
        bundle("/Users/a/Applications/My Postil.app/Contents/MacOS/postil"),
        Some(PathBuf::from("/Users/a/Applications/My Postil.app"))
    );
    assert_eq!(bundle("/Users/a/postil/target/debug/postil"), None);
    assert_eq!(
        bundle("/Applications/Postil.app/Contents/Helpers/postil"),
        None
    );
    assert_eq!(bundle("/Applications/Postil/Contents/MacOS/postil"), None);
    assert_eq!(bundle("postil"), None);
    assert_eq!(
        bundle("/private/var/folders/x/T/AppTranslocation/ABC/d/Postil.app/Contents/MacOS/postil"),
        None
    );
}

#[test]
fn a_swap_replaces_the_app_or_puts_it_back() {
    let dir = TempDir::new("update-swap");
    let at = |name: &str| dir.path().join(name);
    let app = |name: &str, mark: &str| {
        fs::create_dir(at(name)).unwrap();
        fs::write(at(name).join("mark"), mark).unwrap();
    };
    let mark = |name: &str| fs::read_to_string(at(name).join("mark")).unwrap();

    app("Postil.app", "old");
    app("new.app", "new");

    swap_with(
        rename,
        &at("Postil.app"),
        &at("new.app"),
        &at("previous.app"),
    )
    .unwrap();

    assert_eq!(mark("Postil.app"), "new");
    assert_eq!(mark("previous.app"), "old");
    assert!(!at("new.app").exists());

    // The new app is gone: the old one is moved back.
    let (_, restored) =
        swap_with(rename, &at("Postil.app"), &at("gone.app"), &at("kept.app")).unwrap_err();
    assert!(restored);
    assert_eq!(mark("Postil.app"), "new");
    assert!(!at("kept.app").exists());

    // Nothing installed to replace: nothing is moved.
    let (_, restored) =
        swap_with(rename, &at("None.app"), &at("previous.app"), &at("x.app")).unwrap_err();
    assert!(restored);
    assert_eq!(mark("previous.app"), "old");

    // The new app cannot be moved in, nor the old one back: it is where it was moved to, and
    // the caller is told to keep it.
    let mut moves = 0;
    let once = |from: &Path, to: &Path| {
        moves += 1;
        if moves == 1 {
            fs::rename(from, to)
        } else {
            Err(io::Error::from(io::ErrorKind::PermissionDenied))
        }
    };

    app("next.app", "next");
    let (why, restored) =
        swap_with(once, &at("Postil.app"), &at("next.app"), &at("held.app")).unwrap_err();
    assert!(!restored);
    assert!(why.contains("held.app"), "{why}");
    assert_eq!(mark("held.app"), "new");
    assert_eq!(mark("next.app"), "next");
    assert!(!at("Postil.app").exists());
}

#[test]
fn what_was_unpacked_must_be_postil_s_app_alone_and_of_an_app_s_size() {
    let dir = TempDir::new("update-unpacked");
    let at = |name: &str| dir.path().join(name);
    let refused = |folder: &Path| assert!(only_app(folder).is_err(), "{}", folder.display());

    fs::create_dir_all(at("good/Postil.app/Contents")).unwrap();
    assert_eq!(only_app(&at("good")).unwrap(), at("good/Postil.app"));

    refused(&at("missing"));
    fs::create_dir(at("empty")).unwrap();
    refused(&at("empty"));
    fs::create_dir_all(at("other/Other.app")).unwrap();
    refused(&at("other"));
    fs::create_dir(at("file")).unwrap();
    fs::write(at("file/Postil.app"), "not a folder").unwrap();
    refused(&at("file"));
    fs::create_dir(at("link")).unwrap();
    std::os::unix::fs::symlink(at("good/Postil.app"), at("link/Postil.app")).unwrap();
    refused(&at("link"));
    fs::create_dir_all(at("two/Postil.app")).unwrap();
    fs::write(at("two/.hidden"), "beside").unwrap();
    refused(&at("two"));

    // Three entries (a folder, and two files of 10 and 20 bytes in it), and their bytes.
    let app = at("good/Postil.app");
    fs::write(app.join("Contents/a"), [0u8; 10]).unwrap();
    fs::write(app.join("Contents/b"), [0u8; 20]).unwrap();

    assert_eq!(check_size(&app, MAX_UNPACKED, 3), Ok(()));
    assert!(check_size(&app, MAX_UNPACKED, 2).is_err());

    let folder = fs::symlink_metadata(app.join("Contents")).unwrap().len();
    assert_eq!(check_size(&app, folder + 30, MAX_ENTRIES), Ok(()));
    assert!(check_size(&app, folder + 29, MAX_ENTRIES).is_err());
    // A link is counted as a link: what it points to is not walked.
    std::os::unix::fs::symlink(dir.path(), app.join("Contents/up")).unwrap();
    assert_eq!(check_size(&app, MAX_UNPACKED, 4), Ok(()));
    assert!(check_size(&at("missing"), MAX_UNPACKED, MAX_ENTRIES).is_err());
}

/// The CRC-32 a zip keeps of each file.
fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = u32::MAX;
    for byte in bytes {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb8_8320 & 0u32.wrapping_sub(crc & 1));
        }
    }
    !crc
}

/// A zip's entry: its name, its Unix mode with the file type, and its contents.
type Entry<'a> = (&'a str, u32, &'a [u8]);

/// A zip of `entries`, stored as they are.
fn zip_of(entries: &[Entry<'_>]) -> Vec<u8> {
    fn le16(zip: &mut Vec<u8>, values: &[u16]) {
        for value in values {
            zip.extend(value.to_le_bytes());
        }
    }

    fn le32(zip: &mut Vec<u8>, values: &[u32]) {
        for value in values {
            zip.extend(value.to_le_bytes());
        }
    }

    let short = |length: usize| u16::try_from(length).unwrap();
    let long = |length: usize| u32::try_from(length).unwrap();

    let mut zip = Vec::new();
    let mut directory = Vec::new();
    for (name, mode, contents) in entries {
        let offset = long(zip.len());
        let sizes = [crc32(contents), long(contents.len()), long(contents.len())];

        // A local header: version needed, flags, method (stored), time, date.
        le32(&mut zip, &[0x0403_4b50]);
        le16(&mut zip, &[10, 0, 0, 0, 0x21]);
        le32(&mut zip, &sizes);
        le16(&mut zip, &[short(name.len()), 0]);
        zip.extend(name.as_bytes());
        zip.extend(*contents);

        // Its entry in the directory, made on Unix (3), which is what gives it a mode.
        le32(&mut directory, &[0x0201_4b50]);
        le16(&mut directory, &[0x0314, 10, 0, 0, 0, 0x21]);
        le32(&mut directory, &sizes);
        le16(&mut directory, &[short(name.len()), 0, 0, 0, 0]);
        le32(&mut directory, &[mode << 16, offset]);
        directory.extend(name.as_bytes());
    }

    let (start, length) = (long(zip.len()), long(directory.len()));
    zip.extend(directory);
    le32(&mut zip, &[0x0605_4b50]);
    le16(
        &mut zip,
        &[0, 0, short(entries.len()), short(entries.len())],
    );
    le32(&mut zip, &[length, start]);
    le16(&mut zip, &[0]);

    zip
}

/// Every file and link under `root`, by its path from it.
fn tree(root: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut folders = vec![root.to_owned()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            if fs::symlink_metadata(&path).unwrap().is_dir() {
                folders.push(path);
            } else {
                let inside = path.strip_prefix(root).unwrap();
                found.push(inside.to_string_lossy().into_owned());
            }
        }
    }

    found.sort();

    found
}

/// The real `/usr/bin/ditto`, on zips made to write outside the folder they are unpacked
/// into: an update's zip is unpacked before its signature can be checked, so this is what
/// [`Install::run`] relies on.
#[test]
fn ditto_keeps_a_hostile_zip_inside_its_folder() {
    const FILE: u32 = 0o100_644;
    const LINK: u32 = 0o120_777;

    let dir = TempDir::new("update-ditto");
    let root = fs::canonicalize(dir.path()).unwrap();
    let outside = root.join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("kept"), "kept").unwrap();
    let target = outside.to_str().unwrap().to_owned();
    let absolute = format!("{target}/absolute");

    let zips: [(&str, Vec<Entry<'_>>); 4] = [
        // The harness itself: a plain zip unpacks, so the others are zips `ditto` reads.
        ("plain", vec![("Postil.app/ok", FILE, b"ok")]),
        // A link out of the folder, then a file written through it.
        (
            "link",
            vec![
                ("link", LINK, target.as_bytes()),
                ("link/evil", FILE, b"evil"),
            ],
        ),
        (
            "dots",
            vec![
                ("../escaped", FILE, b"escaped"),
                ("Postil.app/../../escaped", FILE, b"escaped"),
            ],
        ),
        ("absolute", vec![(&absolute, FILE, b"absolute")]),
    ];

    let mut done = Vec::new();
    for (name, entries) in zips {
        let work = root.join(name);
        fs::create_dir(&work).unwrap();

        let zip = work.join("update.zip");
        fs::write(&zip, zip_of(&entries)).unwrap();

        let unpacked = work.join("unpacked");
        let mut args = words(&["-x", "-k"]);
        args.push((&zip).into());
        args.push((&unpacked).into());
        let ran = System::default()
            .run(DITTO, &args, Duration::from_mins(1), 0)
            .unwrap();
        if name == "plain" {
            assert!(ran.ok, "{}", ran.stderr);
            assert_eq!(tree(&unpacked), ["Postil.app/ok"]);
        }

        // Whether it refused the zip or unpacked it, nothing is outside the folder.
        assert_eq!(tree(&outside), ["kept"], "{name}");

        done.push(format!("{name}/update.zip"));
        let mut expected = done.clone();
        expected.push("outside/kept".to_owned());
        expected.sort();
        let beside: Vec<String> = tree(&root)
            .into_iter()
            .filter(|path| !path.contains("/unpacked/"))
            .collect();
        assert_eq!(beside, expected, "{name}");
    }
}

#[test]
fn work_folders_a_crash_left_are_removed_once_stale() {
    let dir = TempDir::new("update-stale");
    let at = |name: &str| dir.path().join(name);
    let own = at(".Postil-update-1");
    fs::create_dir(&own).unwrap();
    fs::create_dir_all(at(".Postil-update-2/unpacked/Postil.app")).unwrap();
    fs::create_dir_all(at(".Postil-update-3/Postil 0.1.0.app")).unwrap();
    fs::write(at(".Postil-update-4"), "a file").unwrap();
    fs::create_dir(at("Other")).unwrap();
    std::os::unix::fs::symlink(at("Other"), at(".Postil-update-5")).unwrap();

    let names = || {
        let mut names: Vec<String> = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    };

    let all = names();
    assert_eq!(all.len(), 6);

    // Fresh ones may be an install under way in another window.
    let now = std::time::SystemTime::now();
    remove_stale(dir.path(), &own, now + STALE_AFTER - Duration::from_mins(1));
    assert_eq!(names(), all);

    // Stale, only the folder a crash left goes: not this install's, not one holding the
    // previous app, and nothing that is not a real folder of that name.
    remove_stale(dir.path(), &own, now + STALE_AFTER + Duration::from_mins(1));
    let left: Vec<String> = all
        .into_iter()
        .filter(|name| name != ".Postil-update-2")
        .collect();
    assert_eq!(names(), left);
}

#[test]
fn a_background_check_is_due_once_a_day_and_never_when_off() {
    let day = BACKGROUND_EVERY;
    assert!(background_due(true, 0, 5 * day), "never checked");
    assert!(background_due(true, day, 2 * day));
    assert!(!background_due(true, day, 2 * day - 1));
    assert!(!background_due(true, day, day));
    assert!(background_due(true, 3 * day, day), "the clock was set back");
    assert!(!background_due(false, 0, 5 * day));
}

#[test]
fn a_check_offers_a_newer_release_and_nothing_else() {
    let app = Installed::new("update-check", |_| {});
    assert_eq!(app.updater.view().update, None);

    let view = app.updater.check(Asked::Manual, 1000).unwrap();
    assert!(view.checked);
    assert_eq!(view.current, env!("CARGO_PKG_VERSION"));

    let offer = view.update.unwrap();
    assert_eq!(offer.version, "0.2.0");
    assert_eq!(offer.notes, "What is new");
    assert_eq!(offer.url, format!("{RELEASE_PAGES}v0.2.0"));
    assert!(offer.can_install, "{:?}", offer.why);
    assert!(!app.fake.downloaded(), "a check downloads nothing");

    for (tag, why) in [("v0.1.0", "the same"), ("v0.0.9", "older")] {
        let app = Installed::new("update-check-same", |fake| {
            fake.latest = Some(good_release(tag));
        });

        let view = app.updater.check(Asked::Manual, 1000).unwrap();
        assert_eq!(view.update, None, "{why}");
        assert!(view.checked);
        assert_eq!(
            app.fake.ran(CODESIGN),
            0,
            "no signature is read for no update"
        );
        assert!(app.updater.install().is_err());
    }

    let none = Installed::new("update-check-none", |fake| fake.latest = None);
    assert_eq!(
        none.updater.check(Asked::Manual, 1000).unwrap().update,
        None
    );

    let offline = Installed::new("update-check-offline", |fake| fake.online = false);
    let error = offline.updater.check(Asked::Manual, 1000).unwrap_err();
    assert!(error.contains("Could not resolve host"), "{error}");
    assert_eq!(offline.updater.view().update, None);

    let odd = Installed::new("update-check-odd", |fake| {
        fake.latest = Some(b"{\"tag_name\": \"nightly\"}".to_vec());
    });
    assert!(odd.updater.check(Asked::Manual, 1000).is_err());
}

#[test]
fn a_background_check_asks_github_once_a_day_and_only_when_on() {
    let day = BACKGROUND_EVERY;
    let app = Installed::new("update-background", |_| {});
    let off = Asked::Background { enabled: false };
    let on = Asked::Background { enabled: true };

    let view = app.updater.check(off, 10 * day).unwrap();
    assert!(!view.checked);
    assert_eq!(app.fake.ran(CURL), 0);

    let view = app.updater.check(on, 10 * day).unwrap();
    assert!(view.checked && view.update.is_some());
    assert_eq!(app.fake.ran(CURL), 1);

    // Within the day, by the file: a new start of the app asks nothing either.
    let again = Updater::of(
        Box::new(std::sync::Arc::clone(&app.fake)),
        app.updater.state_file.clone(),
        None,
        "aarch64",
        "0.1.0",
    );
    assert!(!again.check(on, 11 * day - 1).unwrap().checked);
    assert_eq!(app.fake.ran(CURL), 1);

    // A day later it asks; this copy runs from no bundle, so it only tells.
    let view = again.check(on, 11 * day).unwrap();
    assert_eq!(app.fake.ran(CURL), 2);
    let offer = view.update.unwrap();
    assert!(!offer.can_install);
    assert_eq!(offer.why.as_deref(), Some(NOT_BUNDLED));

    // The engineer's own check asks whenever it is made, and with the setting off.
    assert!(app.updater.check(Asked::Manual, 11 * day).unwrap().checked);
    assert_eq!(app.fake.ran(CURL), 3);

    // It never waits: with a check or an install under way it answers with what is known.
    let busy = Installed::new("update-background-busy", |_| {});
    {
        let _held = lock(&busy.updater.working);
        assert!(!busy.updater.check(on, 10 * day).unwrap().checked);
        busy.updater.installing.store(true, Ordering::SeqCst);
        let view = busy.updater.check(Asked::Manual, 10 * day).unwrap();
        assert!(view.installing && !view.checked);
        busy.updater.installing.store(false, Ordering::SeqCst);
    }

    assert_eq!(busy.fake.ran(CURL), 0);
    assert!(busy.updater.check(on, 10 * day).unwrap().checked);

    // Without a file to keep the time in, this run still knows when it asked.
    let unfiled = Updater::of(
        Box::new(std::sync::Arc::clone(&app.fake)),
        None,
        None,
        "aarch64",
        "0.1.0",
    );
    assert!(unfiled.check(on, 10 * day).unwrap().checked);
    lock(&unfiled.known).tried = None;
    assert!(!unfiled.check(on, 11 * day - 1).unwrap().checked);
    assert!(unfiled.check(on, 11 * day).unwrap().checked);

    // One that failed is not tried again on the next page load.
    let offline = Installed::new("update-background-offline", |fake| fake.online = false);
    assert!(offline.updater.check(on, day).is_err());
    assert!(!offline.updater.check(on, day).unwrap().checked);
    assert_eq!(offline.fake.ran(CURL), 1);
}

#[test]
fn a_verified_update_replaces_the_app_and_the_old_one_goes_to_the_trash() {
    let app = Installed::new("update-install", |_| {});
    let view = app.check_and_install().unwrap();
    assert_eq!(view.installed.as_deref(), Some("0.2.0"));
    assert_eq!(app.installed(), "new");
    assert_eq!(app.beside(), ["Postil.app"], "the work folder is removed");

    let trashed = lock(&app.fake.trashed).clone();
    assert_eq!(trashed.len(), 1);
    assert!(trashed[0].ends_with("Postil 0.1.0.app"), "{trashed:?}");
    assert!(!view.installing);

    // Not twice; and the relaunch opens the bundle that was replaced, once.
    assert!(app.updater.install().is_err());
    app.updater.relaunch().unwrap();
    app.updater.relaunch().unwrap();
    assert_eq!(*lock(&app.fake.relaunched), [app.bundle()]);
}

#[test]
fn nothing_is_swapped_once_the_app_closes_and_closing_waits_for_a_swap() {
    let app = Installed::new("update-closing", |_| {});
    assert!(app.updater.check(Asked::Manual, 1000).is_ok());
    app.updater.close();

    let error = app.updater.install().unwrap_err();
    assert!(error.contains("closing"), "{error}");
    assert_eq!(app.installed(), "old");
    assert_eq!(app.beside(), ["Postil.app"]);

    // A swap holds `closing` for its two renames: closing waits for it to let go.
    let app = Installed::new("update-closing-waits", |_| {});
    let closed = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let swapping = lock(&app.updater.closing);
        scope.spawn(|| {
            app.updater.close();
            closed.store(true, Ordering::SeqCst);
        });
        std::thread::sleep(Duration::from_millis(200));
        assert!(!closed.load(Ordering::SeqCst));
        drop(swapping);
    });

    assert!(closed.load(Ordering::SeqCst));
    assert!(*lock(&app.updater.closing));
}

#[test]
fn an_app_in_a_folder_it_cannot_write_to_only_tells_of_an_update() {
    use std::os::unix::fs::PermissionsExt as _;

    if crate::testing::skip_as_root() {
        return;
    }

    let app = Installed::new("update-read-only", |_| {});
    let folder = app.bundle().parent().unwrap().to_owned();
    let allow = |mode: u32| fs::set_permissions(&folder, fs::Permissions::from_mode(mode)).unwrap();

    allow(0o555);
    let offer = app.updater.check(Asked::Manual, 1000).unwrap().update;
    let install = app.updater.install();
    allow(0o755);

    let offer = offer.unwrap();
    assert!(!offer.can_install);
    let why = offer.why.unwrap();
    assert!(why.contains("cannot write"), "{why}");
    assert_eq!(install.unwrap_err(), why);
    assert!(!app.fake.downloaded());

    // That may change (the engineer moves the app, or is given the folder), so it is asked
    // again at the next check; what the signature says is not.
    let signatures = app.fake.ran(CODESIGN);
    assert!(app.check_and_install().is_ok());
    assert!(app.fake.ran(CODESIGN) > signatures);
    assert_eq!(app.beside(), ["Postil.app"]);
}

#[test]
fn an_update_that_fails_a_check_is_never_installed() {
    Installed::new("update-bad-sum", |fake| fake.zip = b"another zip".to_vec()).refused("SHA-256");
    Installed::new("update-no-sum", |fake| fake.sums = String::new()).refused("does not list");
    Installed::new("update-unsigned", |fake| fake.verifies = false).refused("code signature");
    Installed::new("update-other-team", |fake| {
        fake.signature = developer_id("ZZZZZ99999");
    })
    .refused("team");
    Installed::new("update-ad-hoc", |fake| fake.signature = AD_HOC.to_owned()).refused("team");
    Installed::new("update-not-notarized", |fake| {
        fake.gatekeeper = Some((true, "accepted\nsource=Developer ID"));
    })
    .refused("notarized");
    Installed::new("update-rejected", |fake| {
        fake.gatekeeper = Some((false, "rejected\nsource=Notarized Developer ID"));
    })
    .refused("notarized");

    // A check that cannot run is a check that failed.
    Installed::new("update-no-spctl", |fake| fake.gatekeeper = None).refused("spctl");
    Installed::new("update-old-build", |fake| fake.version = "0.1.0").refused("version 0.2.0");

    // What unpacks to anything but the app itself is refused before a tool reads it.
    for unpack in [Unpack::Link, Unpack::Extra] {
        let app = Installed::new("update-not-the-app", |fake| fake.unpack = unpack);
        app.refused("Postil.app alone");
        assert_eq!(app.fake.ran(SPCTL), 0);
    }

    // A swapped file is refused before it is unpacked.
    let app = Installed::new("update-bad-sum-early", |fake| fake.zip = b"x".to_vec());
    app.refused("SHA-256");
    assert_eq!(app.fake.ran(DITTO), 0);
}

#[test]
fn a_copy_without_a_developer_id_only_tells_of_an_update() {
    type Change = fn(&mut Fake);
    let unsigned: [(&str, Change); 3] = [
        ("update-host-ad-hoc", |fake| {
            fake.host_signature = AD_HOC.to_owned();
        }),
        ("update-host-unsigned", |fake| {
            fake.host_signature = String::new();
        }),
        ("update-host-other", |fake| {
            fake.host_signature = developer_id(TEAM).replace(BUNDLE_ID, "com.example.other");
        }),
    ];

    for (name, change) in unsigned {
        let app = Installed::new(name, change);
        let offer = app
            .updater
            .check(Asked::Manual, 1000)
            .unwrap()
            .update
            .unwrap();

        assert_eq!(offer.version, "0.2.0");
        assert!(!offer.can_install);
        assert_eq!(offer.why.as_deref(), Some(NOT_SIGNED));
        assert_eq!(app.updater.install().unwrap_err(), NOT_SIGNED);

        // How it is signed does not change while it runs: it is not asked again.
        let signatures = app.fake.ran(CODESIGN);
        assert!(app.updater.check(Asked::Manual, 2000).is_ok());
        assert_eq!(app.fake.ran(CODESIGN), signatures);
        assert!(!app.fake.downloaded(), "nothing is downloaded to install");
        assert_eq!(app.installed(), "old");
        assert!(app.updater.relaunch().is_err());
    }

    // An Intel build is told of the release, which holds no build for it.
    let dir = TempDir::new("update-intel");
    let bundle = dir.path().join("Postil.app");
    let fake = std::sync::Arc::new(Fake::new(&bundle));
    let updater = Updater::of(
        Box::new(std::sync::Arc::clone(&fake)),
        None,
        Some(bundle.join("Contents/MacOS/postil")),
        "x86_64",
        "0.1.0",
    );
    let offer = updater.check(Asked::Manual, 1000).unwrap().update.unwrap();
    assert!(!offer.can_install);
    assert!(updater.install().is_err());
    assert!(!fake.downloaded());
}

#[test]
fn a_test_s_tools_reach_nothing() {
    let updater = Updater::new(Box::new(NoTools), None);
    assert!(updater.check(Asked::Manual, 1000).is_err());
    assert!(updater.install().is_err());
    assert!(updater.relaunch().is_err());
}

#[test]
fn the_system_s_tools_run_a_program_to_its_end_and_say_how_it_went() {
    let run = |program: &str, args: &[&str]| {
        System::default().run(program, &words(args), Duration::from_secs(30), 64)
    };

    let said = run("/bin/echo", &["one", "two"]).unwrap();
    assert!(said.ok && !said.cut);
    assert_eq!(said.stdout, b"one two\n");

    let failed = run("/bin/sh", &["-c", "echo why >&2; exit 3"]).unwrap();
    assert!(!failed.ok);
    assert_eq!(failed.stderr, "why");

    assert!(run("/bin/echo", &[&"x".repeat(100)]).unwrap().cut);
    assert!(run("/nonexistent/postil-tool", &[]).is_err());

    // Once the app closes, a tool is ended as it starts: nothing waits a download out.
    let closed = System::default();
    closed.close();
    let began = Instant::now();
    let ended = closed
        .run("/bin/sleep", &words(&["30"]), Duration::from_secs(60), 0)
        .unwrap();

    assert!(!ended.ok);
    assert!(began.elapsed() < Duration::from_secs(20));
}

/// The release workflow proves the zip it publishes with the requirement the updater will
/// hold it to: the two are one text, with the workflow's team in the team's place.
#[test]
fn the_release_workflow_checks_the_updater_s_own_requirement() {
    let workflow = include_str!("../../.github/workflows/release.yml");
    let asked = requirement("${APPLE_TEAM_ID}").replace('"', "\\\"");
    assert!(workflow.contains(&format!("-R={asked}")), "{asked}");
    assert!(workflow.contains("source=Notarized Developer ID"));
}
