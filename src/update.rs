//! Updates: asks GitHub for the latest release of `GeorgiosDelkos/postil`, and replaces the
//! installed app with it once the download is proven to be Postil's developer's
//! (docs/updates.md).
//!
//! What is trusted is the running app's own code signature, not GitHub: an update is installed
//! only when it is signed with a Developer ID of the team that signed the running app, under
//! Postil's bundle identifier, and notarized. So a build that is not signed that way (`cargo
//! run`, an ad-hoc `scripts/install.sh`) has no team to hold an update to, and only ever says
//! that an update exists. The checks, in order, each of which must pass, and each of whose
//! tools must run:
//!
//! 1. the download's address is `https://github.com/GeorgiosDelkos/postil/releases/download/`
//!    `<tag>/<asset>`, as built here from the tag, and the address GitHub names is that one;
//! 2. the zip's SHA-256 is the one the release's `SHA256SUMS.txt` lists (a damaged or swapped
//!    file; the list comes from the same release, so it is no proof of who made it);
//! 3. `codesign --verify --deep --strict` accepts the unpacked app against a requirement
//!    naming Apple's Developer ID chain, the bundle identifier and the running app's team;
//! 4. the signature it shows is a `Developer ID Application` one of that team and identifier;
//! 5. Gatekeeper (`spctl --assess`) sees a notarized Developer ID app;
//! 6. the app's version is the release's, so an older signed build is not taken for a new one.
//!
//! The zip is unpacked before 3 to 6 can run, by `ditto`, into a folder of its own beside the
//! installed app; what it made must be `Postil.app` alone, a real folder of an app's size.
//!
//! Only then is the installed bundle swapped, by two renames within its folder, the first
//! undone when the second fails; the old bundle goes to the Trash. The app does not exit
//! between the two renames ([`Updater::close`]).
//!
//! Nothing here uses the network or a tool but through [`Tools`], so the tests run without
//! either. The requests carry nothing of the user's: a fixed address and `postil/<version>`.

use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::io::{self, Read as _};
use std::os::unix::fs::DirBuilderExt as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, TryLockError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::sync::lock;

/// Where the latest published release is asked for. GitHub leaves drafts and prereleases out
/// of `latest`; [`parse_release`] refuses them all the same.
const LATEST: &str = "https://api.github.com/repos/GeorgiosDelkos/postil/releases/latest";

/// What every download's address starts with.
const DOWNLOADS: &str = "https://github.com/GeorgiosDelkos/postil/releases/download/";

/// What a release's page starts with.
const RELEASE_PAGES: &str = "https://github.com/GeorgiosDelkos/postil/releases/tag/";

/// The checksum list `.github/workflows/release.yml` publishes beside the zip.
const SUMS: &str = "SHA256SUMS.txt";

/// The bundle identifier `scripts/bundle.sh` writes, which the signature carries.
const BUNDLE_ID: &str = "io.github.georgiosdelkos.postil";

/// How long between two background checks: a day.
const BACKGROUND_EVERY: u64 = 24 * 60 * 60;

/// How long a background check that failed is not tried again: the page asks on every load.
const RETRY_AFTER: Duration = Duration::from_hours(1);

/// The most of the release notes the page is given, in characters.
const MAX_NOTES: usize = 20_000;

/// The largest reply read from GitHub's API, and the largest checksum list.
const MAX_TEXT: usize = 1 << 20;

/// The largest zip downloaded. The app is about 10 MB (2026-12-18).
const MAX_ZIP: u64 = 100 << 20;

/// How long `ditto` may take to unpack a download: seconds for the app, and the bound on what
/// a zip made to fill the disk can write before it is stopped and its folder removed.
const UNPACK_LIMIT: Duration = Duration::from_mins(2);

/// How long the helper that reopens the app waits for this process to exit, and a little
/// more: within it no second helper is started.
const RELAUNCH_WAIT: Duration = Duration::from_secs(25);

/// A version `X.Y.Z`. A prerelease (`1.2.3-rc.1`) is not one, so it is never offered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Version {
    major: u64,
    minor: u64,
    patch: u64,
}

impl Version {
    /// Reads `X.Y.Z`: three numbers of digits only, none longer than 9 digits.
    pub(crate) fn parse(text: &str) -> Option<Self> {
        let mut parts = text.split('.').map(|part| {
            let plain = !part.is_empty()
                && part.len() <= 9
                && part.bytes().all(|byte| byte.is_ascii_digit())
                && (part == "0" || !part.starts_with('0'));
            plain.then(|| part.parse::<u64>().ok()).flatten()
        });
        let version = Self {
            major: parts.next()??,
            minor: parts.next()??,
            patch: parts.next()??,
        };
        parts.next().is_none().then_some(version)
    }

    /// Reads a release's tag, `vX.Y.Z`.
    pub(crate) fn from_tag(tag: &str) -> Option<Self> {
        tag.strip_prefix('v').and_then(Self::parse)
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// A published release, as far as an update needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Release {
    version: Version,
    notes: String,
    /// Each asset's name and the address GitHub gives for it, unchecked until [`downloads`].
    assets: Vec<(String, String)>,
}

impl Release {
    /// The tag, `vX.Y.Z`: built from the version, so it holds nothing else.
    fn tag(&self) -> String {
        format!("v{}", self.version)
    }

    fn page(&self) -> String {
        format!("{RELEASE_PAGES}{}", self.tag())
    }
}

#[derive(Deserialize)]
struct RawRelease {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    assets: Vec<RawAsset>,
}

#[derive(Deserialize)]
struct RawAsset {
    name: String,
    browser_download_url: String,
}

/// Reads GitHub's reply to [`LATEST`]. A draft, a prerelease and a tag that is not `vX.Y.Z`
/// are refused, never taken for a version.
pub(crate) fn parse_release(json: &[u8]) -> Result<Release, String> {
    let raw: RawRelease = serde_json::from_slice(json)
        .map_err(|error| format!("GitHub's reply is not a release: {error}"))?;
    if raw.draft || raw.prerelease {
        return Err("GitHub's latest release is a draft or a prerelease".to_owned());
    }

    let version = Version::from_tag(&raw.tag_name)
        .ok_or_else(|| "GitHub's latest release has a tag that is not vX.Y.Z".to_owned())?;

    let mut notes: String = raw.body.unwrap_or_default();
    if let Some((cut, _)) = notes.char_indices().nth(MAX_NOTES) {
        notes.truncate(cut);
    }

    Ok(Release {
        version,
        notes,
        assets: raw
            .assets
            .into_iter()
            .map(|asset| (asset.name, asset.browser_download_url))
            .collect(),
    })
}

/// The two files of a release an install needs.
#[derive(Debug, PartialEq, Eq)]
struct Downloads {
    zip_name: String,
    zip: String,
    sums: String,
}

/// The name of the app's zip in the release of `tag` for the processor `arch` (Rust's name
/// for it); `None` for a processor no release is built for.
fn zip_name(tag: &str, arch: &str) -> Option<String> {
    (arch == "aarch64").then(|| format!("Postil-{tag}-macos-arm64.zip"))
}

/// The addresses of `release`'s zip and checksum list. Each is built here from the tag and
/// the asset's name, and the address GitHub names must be that very one: another host, plain
/// http, another repository or another tag is refused.
fn downloads(release: &Release, arch: &str) -> Result<Downloads, String> {
    let tag = release.tag();
    let zip_name = zip_name(&tag, arch)
        .ok_or_else(|| "releases are built for Apple Silicon Macs only".to_owned())?;
    let address = |name: &str| {
        let named = release
            .assets
            .iter()
            .find(|(asset, _)| asset == name)
            .map(|(_, url)| url.as_str())
            .ok_or_else(|| format!("release {tag} has no {name}"))?;
        let expected = format!("{DOWNLOADS}{tag}/{name}");
        if named == expected {
            Ok(expected)
        } else {
            Err(format!(
                "release {tag} names an unexpected address for {name}"
            ))
        }
    };

    Ok(Downloads {
        zip: address(&zip_name)?,
        sums: address(SUMS)?,
        zip_name,
    })
}

/// A SHA-256 digest.
type Digest = [u8; 32];

/// Reads 64 hexadecimal digits.
fn parse_digest(text: &str) -> Option<Digest> {
    let bytes = text.as_bytes();
    if bytes.len() != 64 {
        return None;
    }
    let mut digest = [0; 32];
    for (byte, [high, low]) in digest.iter_mut().zip(bytes.as_chunks::<2>().0) {
        let high = char::from(*high).to_digit(16)?;
        let low = char::from(*low).to_digit(16)?;
        *byte = u8::try_from(high * 16 + low).ok()?;
    }

    Some(digest)
}

/// The digest `sums` (the text of a `shasum -a 256` list) gives for the file `name`. The file
/// must be listed, and listed once: a list naming it twice is not one to choose from.
fn checksum_for(sums: &str, name: &str) -> Result<Digest, String> {
    let mut found = None;
    for line in sums.lines() {
        // `<digest>  <name>`, or `<digest> *<name>` for a file read as binary.
        let Some((digest, file)) = line.split_once(' ') else {
            continue;
        };
        let file = file
            .strip_prefix(' ')
            .or_else(|| file.strip_prefix('*'))
            .unwrap_or(file);
        if file != name {
            continue;
        }
        let digest = parse_digest(digest)
            .ok_or_else(|| format!("{SUMS} has no SHA-256 digest on the line of {name}"))?;
        if found.replace(digest).is_some() {
            return Err(format!("{SUMS} lists {name} twice"));
        }
    }
    found.ok_or_else(|| format!("{SUMS} does not list {name}"))
}

/// SHA-256's round constants (FIPS 180-4, 4.2.2).
#[rustfmt::skip]
const K: [u32; 64] = [
    0x428a_2f98, 0x7137_4491, 0xb5c0_fbcf, 0xe9b5_dba5, 0x3956_c25b, 0x59f1_11f1,
    0x923f_82a4, 0xab1c_5ed5, 0xd807_aa98, 0x1283_5b01, 0x2431_85be, 0x550c_7dc3,
    0x72be_5d74, 0x80de_b1fe, 0x9bdc_06a7, 0xc19b_f174, 0xe49b_69c1, 0xefbe_4786,
    0x0fc1_9dc6, 0x240c_a1cc, 0x2de9_2c6f, 0x4a74_84aa, 0x5cb0_a9dc, 0x76f9_88da,
    0x983e_5152, 0xa831_c66d, 0xb003_27c8, 0xbf59_7fc7, 0xc6e0_0bf3, 0xd5a7_9147,
    0x06ca_6351, 0x1429_2967, 0x27b7_0a85, 0x2e1b_2138, 0x4d2c_6dfc, 0x5338_0d13,
    0x650a_7354, 0x766a_0abb, 0x81c2_c92e, 0x9272_2c85, 0xa2bf_e8a1, 0xa81a_664b,
    0xc24b_8b70, 0xc76c_51a3, 0xd192_e819, 0xd699_0624, 0xf40e_3585, 0x106a_a070,
    0x19a4_c116, 0x1e37_6c08, 0x2748_774c, 0x34b0_bcb5, 0x391c_0cb3, 0x4ed8_aa4a,
    0x5b9c_ca4f, 0x682e_6ff3, 0x748f_82ee, 0x78a5_636f, 0x84c8_7814, 0x8cc7_0208,
    0x90be_fffa, 0xa450_6ceb, 0xbef9_a3f7, 0xc671_78f2,
];

/// SHA-256 (FIPS 180-4), written here because the app has no hashing crate on macOS and the
/// digest of a 10 MB file is all it is for; the tests hold it to the standard's examples.
struct Sha256 {
    state: [u32; 8],
    block: [u8; 64],
    /// How many bytes of `block` are filled.
    filled: usize,
    /// How many bytes were hashed.
    len: u64,
}

impl Sha256 {
    fn new() -> Self {
        Self {
            state: [
                0x6a09_e667,
                0xbb67_ae85,
                0x3c6e_f372,
                0xa54f_f53a,
                0x510e_527f,
                0x9b05_688c,
                0x1f83_d9ab,
                0x5be0_cd19,
            ],
            block: [0; 64],
            filled: 0,
            len: 0,
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.len = self.len.wrapping_add(data.len() as u64);
        while !data.is_empty() {
            let take = (64 - self.filled).min(data.len());
            self.block[self.filled..self.filled + take].copy_from_slice(&data[..take]);
            self.filled += take;
            data = &data[take..];
            if self.filled == 64 {
                compress(&mut self.state, &self.block);
                self.filled = 0;
            }
        }
    }

    fn finish(mut self) -> Digest {
        let bits = self.len.wrapping_mul(8);
        self.update(&[0x80]);
        while self.filled != 56 {
            self.update(&[0]);
        }
        self.update(&bits.to_be_bytes());

        let mut digest = [0; 32];
        for (bytes, word) in digest.as_chunks_mut::<4>().0.iter_mut().zip(self.state) {
            *bytes = word.to_be_bytes();
        }

        digest
    }
}

#[expect(
    clippy::many_single_char_names,
    reason = "the working variables a to h, as the standard names them"
)]
fn compress(state: &mut [u32; 8], block: &[u8; 64]) {
    let mut w = [0u32; 64];
    for (word, bytes) in w.iter_mut().zip(block.as_chunks::<4>().0) {
        *word = u32::from_be_bytes(*bytes);
    }

    for i in 16..64 {
        let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
        let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
        w[i] = w[i - 16]
            .wrapping_add(s0)
            .wrapping_add(w[i - 7])
            .wrapping_add(s1);
    }

    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
    for (k, w) in K.iter().zip(w) {
        let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
        let ch = (e & f) ^ (!e & g);
        let t1 = h
            .wrapping_add(s1)
            .wrapping_add(ch)
            .wrapping_add(*k)
            .wrapping_add(w);

        let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
        let maj = (a & b) ^ (a & c) ^ (b & c);
        let t2 = s0.wrapping_add(maj);

        h = g;
        g = f;
        f = e;
        e = d.wrapping_add(t1);
        d = c;
        c = b;
        b = a;
        a = t1.wrapping_add(t2);
    }

    for (word, add) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
        *word = word.wrapping_add(add);
    }
}

#[cfg(test)]
fn sha256(data: &[u8]) -> Digest {
    let mut hash = Sha256::new();
    hash.update(data);
    hash.finish()
}

/// The SHA-256 of the file at `path`, and its size.
fn sha256_file(path: &Path) -> io::Result<(Digest, u64)> {
    let mut file = fs::File::open(path)?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 1 << 16];

    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            let size = hash.len;

            return Ok((hash.finish(), size));
        }
        hash.update(&buffer[..read]);
    }
}

/// Checks that the file at `path` has the digest `expected`.
fn check_digest(path: &Path, expected: &Digest) -> Result<(), String> {
    let (digest, size) =
        sha256_file(path).map_err(|error| format!("the download cannot be read: {error}"))?;
    if size > MAX_ZIP {
        return Err("the download is larger than any release of Postil".to_owned());
    }
    if &digest == expected {
        Ok(())
    } else {
        Err(format!(
            "the download's SHA-256 is not the one {SUMS} lists for it"
        ))
    }
}

/// What `codesign --display --verbose=2` says of a signature, as far as it is checked.
#[derive(Debug, Default, PartialEq, Eq)]
struct Signature {
    identifier: Option<String>,
    /// The first authority: the certificate the code is signed with.
    authority: Option<String>,
    team: Option<String>,
}

/// Reads `codesign --display --verbose=2`'s lines. An ad-hoc signature has no authority and
/// the team `not set`.
fn parse_signature(shown: &str) -> Signature {
    let mut signature = Signature::default();
    for line in shown.lines() {
        if let Some(identifier) = line.strip_prefix("Identifier=") {
            signature
                .identifier
                .get_or_insert_with(|| identifier.to_owned());
        } else if let Some(authority) = line.strip_prefix("Authority=") {
            signature
                .authority
                .get_or_insert_with(|| authority.to_owned());
        } else if let Some(team) = line.strip_prefix("TeamIdentifier=") {
            signature.team.get_or_insert_with(|| team.to_owned());
        }
    }
    signature
}

/// Whether `team` has the shape of an Apple team identifier: ten capitals and digits. It goes
/// into a requirement's text ([`requirement`]), so nothing else may pass.
fn is_team_id(team: &str) -> bool {
    team.len() == 10
        && team
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
}

/// The team of a `Developer ID Application` signature of Postil; `None` for any other
/// signature: ad-hoc, a development certificate, another app's.
fn developer_team(signature: &Signature) -> Option<&str> {
    let developer_id = signature
        .authority
        .as_deref()
        .is_some_and(|authority| authority.starts_with("Developer ID Application: "));
    let postil = signature.identifier.as_deref() == Some(BUNDLE_ID);
    signature
        .team
        .as_deref()
        .filter(|team| developer_id && postil && is_team_id(team))
}

/// The code requirement an app of `team` must meet: Apple's Developer ID chain (the
/// intermediate's and the leaf's Developer ID extensions), Postil's identifier, and the team
/// as the certificate's organizational unit. `codesign` checks it against the certificates
/// themselves, where [`parse_signature`] only reads what it prints.
fn requirement(team: &str) -> String {
    format!(
        "anchor apple generic and identifier \"{BUNDLE_ID}\" \
         and certificate 1[field.1.2.840.113635.100.6.2.6] exists \
         and certificate leaf[field.1.2.840.113635.100.6.1.13] exists \
         and certificate leaf[subject.OU] = \"{team}\""
    )
}

/// What the tools said of a downloaded app. Each field is `None` or `false` when its tool
/// refused the app; a tool that could not run at all never gets this far.
#[derive(Debug, Default)]
struct Evidence {
    /// `codesign --verify --deep --strict` accepted it against [`requirement`].
    signed: bool,
    signature: Signature,
    /// What `spctl --assess` printed, when it accepted the app.
    gatekeeper: Option<String>,
    /// The bundle's `CFBundleShortVersionString`.
    version: Option<String>,
}

/// Whether an app with `evidence` may replace the running one, signed by `team`, as the
/// release `version`: every check must hold. The reason names the first that does not.
fn may_install(evidence: &Evidence, team: &str, version: Version) -> Result<(), String> {
    if !is_team_id(team) {
        return Err("the running app has no Developer ID team to hold the update to".to_owned());
    }
    if !evidence.signed {
        return Err(
            "the update's code signature is not valid, or not Postil's developer's".to_owned(),
        );
    }
    if developer_team(&evidence.signature) != Some(team) {
        return Err(
            "the update is not signed with a Developer ID of the team that signed this app"
                .to_owned(),
        );
    }

    let notarized = evidence
        .gatekeeper
        .as_deref()
        .is_some_and(|said| said.contains("source=Notarized Developer ID"));
    if !notarized {
        return Err("Gatekeeper does not see the update as notarized".to_owned());
    }

    if evidence.version.as_deref().map(str::trim) != Some(version.to_string().as_str()) {
        return Err(format!("the update is not version {version}"));
    }

    Ok(())
}

/// How a tool ended.
#[derive(Debug, Default)]
pub(crate) struct Ran {
    /// Whether it exited with success.
    pub(crate) ok: bool,
    pub(crate) stdout: Vec<u8>,
    pub(crate) stderr: String,
    /// Whether its standard output was longer than what was kept.
    pub(crate) cut: bool,
}

/// The outside world an update reaches: the system's tools, the Trash, and a relaunch.
pub(crate) trait Tools: Send + Sync {
    /// Runs `program` (an absolute path) with `args` to its end, within `timeout`, keeping
    /// at most `keep` bytes of its standard output.
    ///
    /// # Errors
    ///
    /// When it cannot be started or did not end in time, in words for the page.
    fn run(
        &self,
        program: &str,
        args: &[OsString],
        timeout: Duration,
        keep: usize,
    ) -> Result<Ran, String>;

    /// Moves `path` to the Trash.
    fn trash(&self, path: &Path) -> io::Result<()>;

    /// Opens the app at `bundle` once this process has exited.
    fn relaunch(&self, bundle: &Path) -> io::Result<()>;

    /// Ends the tool under way, and every one started from now on: the app is closing.
    fn close(&self) {}
}

/// The Mac's own tools, by their absolute paths, so nothing on `PATH` stands in for one.
#[derive(Debug, Default)]
pub(crate) struct System {
    /// The tools under way, ended when the app closes: a download would otherwise outlive it
    /// by minutes. The set changes in one step, so a panic under the lock leaves it whole.
    groups: Mutex<crate::child::Groups>,
}

const CURL: &str = "/usr/bin/curl";
const CODESIGN: &str = "/usr/bin/codesign";
const SPCTL: &str = "/usr/sbin/spctl";
const DITTO: &str = "/usr/bin/ditto";
const PLUTIL: &str = "/usr/bin/plutil";

/// Waits for the process `$1` to exit, at most 20 seconds, then opens the app `$2`. The page
/// asks for it only when it quits next, so a process still running then is one whose quit
/// did not happen, and nothing is opened: not now, and not when the engineer quits later.
const RELAUNCH: &str = "n=0; while /bin/kill -0 \"$1\" 2>/dev/null && [ \"$n\" -lt 100 ]; do \
    /bin/sleep 0.2; n=$((n+1)); done; \
    /bin/kill -0 \"$1\" 2>/dev/null || exec /usr/bin/open \"$2\"";

impl Tools for System {
    fn run(
        &self,
        program: &str,
        args: &[OsString],
        timeout: Duration,
        keep: usize,
    ) -> Result<Ran, String> {
        use crate::child::{Keep, Limits, Outcome, run};

        let limits = Limits {
            timeout,
            stdout: Keep::Head(keep),
            stderr: Some(Keep::Tail(4096)),
            end_group: true,
        };
        let mut command = std::process::Command::new(program);
        command.args(args);

        match run(&mut command, None, &limits, Some(&self.groups)) {
            Outcome::NotStarted(error) => Err(format!("{program} could not be started: {error}")),
            Outcome::TimedOut => Err(format!(
                "{program} did not finish within {} s",
                timeout.as_secs()
            )),
            Outcome::Exited(exit) => Ok(Ran {
                ok: exit.status.is_some_and(|status| status.success()),
                stdout: exit.stdout,
                stderr: String::from_utf8_lossy(&exit.stderr).trim().to_owned(),
                cut: exit.cut,
            }),
        }
    }

    fn trash(&self, path: &Path) -> io::Result<()> {
        crate::files::move_to_trash(path).map(drop)
    }

    fn relaunch(&self, bundle: &Path) -> io::Result<()> {
        use std::os::unix::process::CommandExt as _;
        use std::process::{Command, Stdio};

        // In a group of its own and never waited for: it outlives this process on purpose.
        Command::new("/bin/sh")
            .args(["-c", RELAUNCH, "postil-relaunch"])
            .arg(std::process::id().to_string())
            .arg(bundle)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .map(drop)
    }

    fn close(&self) {
        lock(&self.groups).close();
    }
}

/// Tools that refuse everything: a test's site must reach neither the network nor the
/// machine's code signing.
#[cfg(test)]
#[derive(Debug)]
pub(crate) struct NoTools;

#[cfg(test)]
impl Tools for NoTools {
    fn run(&self, program: &str, _: &[OsString], _: Duration, _: usize) -> Result<Ran, String> {
        Err(format!("{program} is not run in a test"))
    }

    fn trash(&self, _: &Path) -> io::Result<()> {
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }

    fn relaunch(&self, _: &Path) -> io::Result<()> {
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }
}

fn words(args: &[&str]) -> Vec<OsString> {
    args.iter().map(OsString::from).collect()
}

/// `curl`'s arguments for `url`, which must be one of this module's two origins: checked
/// here again, so no caller can send it elsewhere. https only, redirects included (a
/// download is redirected to GitHub's file host), and no `~/.curlrc`.
fn curl(url: &str, max_seconds: u32, max_bytes: u64) -> Result<Vec<OsString>, String> {
    if url != LATEST && !url.starts_with(DOWNLOADS) {
        return Err("an update is fetched from Postil's GitHub releases only".to_owned());
    }
    let user_agent = format!("postil/{}", env!("CARGO_PKG_VERSION"));
    let mut args = words(&[
        "--disable",
        "--fail",
        "--silent",
        "--show-error",
        "--location",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
        "--max-redirs",
        "5",
        "--user-agent",
        &user_agent,
        "--max-time",
        &max_seconds.to_string(),
        "--max-filesize",
        &max_bytes.to_string(),
    ]);
    if url == LATEST {
        args.extend(words(&["--header", "Accept: application/vnd.github+json"]));
    }

    Ok(args)
}

/// What `url` holds, at most [`MAX_TEXT`] bytes; `None` when GitHub answers 404.
fn fetch(tools: &dyn Tools, url: &str) -> Result<Option<Vec<u8>>, String> {
    let mut args = curl(url, 30, MAX_TEXT as u64)?;
    args.push(url.into());
    let ran = tools.run(CURL, &args, Duration::from_secs(40), MAX_TEXT)?;
    if !ran.ok {
        // curl's own words for a 404 (`--fail`): "The requested URL returned error: 404".
        if ran.stderr.contains("error: 404") {
            return Ok(None);
        }

        return Err(format!("GitHub could not be reached: {}", ran.stderr));
    }

    if ran.cut {
        return Err("GitHub's reply is too long to be a release".to_owned());
    }

    Ok(Some(ran.stdout))
}

/// The latest published release, or `None` when the repository has published none.
fn latest(tools: &dyn Tools) -> Result<Option<Release>, String> {
    fetch(tools, LATEST)?
        .map(|json| parse_release(&json))
        .transpose()
}

/// Runs `codesign --display --verbose=2` on `app`, which prints to standard error.
fn show_signature(tools: &dyn Tools, app: &Path) -> Result<Signature, String> {
    let mut args = words(&["--display", "--verbose=2"]);
    args.push(app.into());
    let ran = tools.run(CODESIGN, &args, Duration::from_secs(60), 0)?;

    // An unsigned app is a failure of codesign's, and reads as no signature.
    Ok(parse_signature(&ran.stderr))
}

/// Whether `codesign` accepts `app` against [`requirement`] for `team`, nested code included
/// when `deep`.
fn meets_requirement(
    tools: &dyn Tools,
    app: &Path,
    team: &str,
    deep: bool,
) -> Result<bool, String> {
    let mut args = words(&["--verify", "--strict"]);
    if deep {
        args.push("--deep".into());
    }
    args.push(format!("-R={}", requirement(team)).into());
    args.push(app.into());

    Ok(tools.run(CODESIGN, &args, Duration::from_secs(120), 0)?.ok)
}

/// Asks the tools about the downloaded `app`. Fails when one of them cannot run: an app is
/// never installed on a check that did not happen.
fn examine(tools: &dyn Tools, app: &Path, team: &str) -> Result<Evidence, String> {
    let signed = meets_requirement(tools, app, team, true)?;
    let signature = show_signature(tools, app)?;

    let mut args = words(&["--assess", "--type", "execute", "--verbose=2"]);
    args.push(app.into());
    let assessed = tools.run(SPCTL, &args, Duration::from_secs(120), 4096)?;
    let gatekeeper = assessed.ok.then(|| {
        format!(
            "{}\n{}",
            String::from_utf8_lossy(&assessed.stdout),
            assessed.stderr
        )
    });

    let mut args = words(&["-extract", "CFBundleShortVersionString", "raw", "-o", "-"]);
    args.push(app.join("Contents/Info.plist").into());
    let plist = tools.run(PLUTIL, &args, Duration::from_secs(30), 256)?;
    let version = plist
        .ok
        .then(|| String::from_utf8_lossy(&plist.stdout).into_owned());

    Ok(Evidence {
        signed,
        signature,
        gatekeeper,
        version,
    })
}

/// The app bundle the program at `exe` runs from: `<bundle>.app/Contents/MacOS/<program>`.
/// `None` for a program outside a bundle (`cargo run`), and for one macOS runs from a
/// read-only copy of a quarantined app (App Translocation), which is not the installed one.
fn bundle_of(exe: &Path) -> Option<PathBuf> {
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let bundle = contents.parent()?;
    let shaped = macos.file_name()? == "MacOS"
        && contents.file_name()? == "Contents"
        && bundle.extension()? == "app"
        && bundle.parent().is_some();
    let translocated = bundle
        .components()
        .any(|part| part.as_os_str() == "AppTranslocation");

    (shaped && !translocated).then(|| bundle.to_owned())
}

/// The installed app an update may replace, and the team an update is held to.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Host {
    bundle: PathBuf,
    team: String,
}

/// Why this copy of Postil cannot install an update itself.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Refused {
    /// In words for the page.
    why: String,
    /// Whether it holds for as long as this copy runs (where it runs from, how it is signed),
    /// and so need not be asked again; a tool that failed, or a folder that cannot be written
    /// to today, is asked about at the next check.
    lasting: bool,
}

impl Refused {
    fn lasting(why: &str) -> Self {
        Self {
            why: why.to_owned(),
            lasting: true,
        }
    }

    fn for_now(why: String) -> Self {
        Self {
            why,
            lasting: false,
        }
    }
}

const NOT_BUNDLED: &str = "This copy of Postil does not run from an installed app bundle.";
const NOT_SIGNED: &str = "This copy of Postil is not signed with its developer's Developer ID, \
    so it cannot prove that an update comes from the same developer.";

/// What the folders an install works in start with, beside the installed app.
const WORK_PREFIX: &str = ".Postil-update-";

/// How old a work folder another install left must be before it is removed: far longer than
/// an install's tools may take together, so one under way in another window is left alone.
const STALE_AFTER: Duration = Duration::from_hours(1);

/// The largest app an update may unpack to, and the most files in it. The app is about 25 MB
/// in under 30 files (2026-12-18): far above that, and far below a disk.
const MAX_UNPACKED: u64 = 1 << 30;
const MAX_ENTRIES: usize = 20_000;

/// Makes a folder only this user may look into.
fn make_private(path: &Path) -> io::Result<()> {
    fs::DirBuilder::new().mode(0o700).create(path)
}

/// Checks that a work folder can be made in `folder`, by making one and removing it.
fn check_writable(folder: &Path) -> Result<(), String> {
    let probe = folder.join(format!("{WORK_PREFIX}probe-{}", std::process::id()));
    drop(fs::remove_dir(&probe));
    make_private(&probe)
        .and_then(|()| fs::remove_dir(&probe))
        .map_err(|error| {
            format!(
                "Postil cannot write to {}, where it is installed ({error}).",
                folder.display()
            )
        })
}

/// The running app as an update's host: its bundle, in a folder that can be written to, and
/// the team of its own Developer ID signature, which `codesign` must confirm against the
/// certificates.
fn find_host(tools: &dyn Tools, exe: Option<&Path>) -> Result<Host, Refused> {
    let bundle = exe
        .and_then(bundle_of)
        .ok_or_else(|| Refused::lasting(NOT_BUNDLED))?;
    let signature = show_signature(tools, &bundle).map_err(Refused::for_now)?;
    let team = developer_team(&signature).ok_or_else(|| Refused::lasting(NOT_SIGNED))?;
    if !meets_requirement(tools, &bundle, team, false).map_err(Refused::for_now)? {
        return Err(Refused::lasting(NOT_SIGNED));
    }

    let folder = bundle
        .parent()
        .ok_or_else(|| Refused::lasting(NOT_BUNDLED))?;
    check_writable(folder).map_err(Refused::for_now)?;

    Ok(Host {
        team: team.to_owned(),
        bundle,
    })
}

/// A folder made for one install, removed with what is left in it when the install ends,
/// unless it holds the only copy of the previous app ([`swap_with`]).
struct WorkDir {
    path: PathBuf,
    keep: bool,
}

impl Drop for WorkDir {
    fn drop(&mut self) {
        if !self.keep {
            // Best effort: a leftover is removed by the next install ([`remove_stale`]).
            drop(fs::remove_dir_all(&self.path));
        }
    }
}

/// Removes the work folders in `folder` that an install left when Postil crashed or was
/// killed: real folders of this user's (the owner of `own`, the folder of the install under
/// way), last changed [`STALE_AFTER`] ago or more as of `now`. One that holds an app at its
/// top is kept: that is a previous app a failed swap could not move back.
fn remove_stale(folder: &Path, own: &Path, now: std::time::SystemTime) {
    use std::os::unix::fs::MetadataExt as _;

    let Ok(owner) = fs::symlink_metadata(own).map(|found| found.uid()) else {
        return;
    };
    let Ok(entries) = fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let named = entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.starts_with(WORK_PREFIX));
        let Ok(found) = fs::symlink_metadata(&path) else {
            continue;
        };
        let stale = found
            .modified()
            .ok()
            .and_then(|at| now.duration_since(at).ok())
            .is_some_and(|age| age >= STALE_AFTER);
        if !named || path == own || !found.is_dir() || found.uid() != owner || !stale {
            continue;
        }
        if !holds_app(&path) {
            drop(fs::remove_dir_all(&path));
        }
    }
}

/// Whether the work folder at `path` holds an app at its top: the previous app, which a
/// swap that failed could not move back.
fn holds_app(path: &Path) -> bool {
    fs::read_dir(path).is_ok_and(|inside| {
        inside
            .flatten()
            .any(|entry| entry.path().extension().is_some_and(|kind| kind == "app"))
    })
}

/// The app in `unpacked`, the folder a download was unpacked into: it must hold `Postil.app`,
/// a real folder, and nothing else. A link would have the checks read one app and the swap
/// install another; anything beside the app is not a release of Postil's.
fn only_app(unpacked: &Path) -> Result<PathBuf, String> {
    let no_app = || "the update does not unpack to Postil.app alone".to_owned();
    let mut entries = fs::read_dir(unpacked).map_err(|_| no_app())?;
    let first = entries.next().and_then(Result::ok).ok_or_else(no_app)?;
    if entries.next().is_some() || first.file_name() != "Postil.app" {
        return Err(no_app());
    }

    let app = first.path();
    let is_folder = fs::symlink_metadata(&app).is_ok_and(|found| found.is_dir());

    if is_folder { Ok(app) } else { Err(no_app()) }
}

/// Checks that the tree at `root` holds at most `max_bytes` in at most `max_entries` files,
/// folders and links, following no link: a download that unpacks to far more than an app is
/// refused before any tool reads it.
fn check_size(root: &Path, max_bytes: u64, max_entries: usize) -> Result<(), String> {
    let too_large = || "the update unpacks to far more than Postil is".to_owned();
    let mut bytes = 0u64;
    let mut entries = 0usize;
    let mut folders = vec![root.to_owned()];
    while let Some(folder) = folders.pop() {
        let listed =
            fs::read_dir(&folder).map_err(|error| format!("the update cannot be read: {error}"))?;
        for entry in listed {
            let entry = entry.map_err(|error| format!("the update cannot be read: {error}"))?;
            let found = fs::symlink_metadata(entry.path())
                .map_err(|error| format!("the update cannot be read: {error}"))?;

            entries += 1;
            bytes = bytes.saturating_add(found.len());
            if entries > max_entries || bytes > max_bytes {
                return Err(too_large());
            }

            if found.is_dir() {
                folders.push(entry.path());
            }
        }
    }

    Ok(())
}

/// Puts the app at `new` in the place of the one at `installed`, which moves to `previous`.
/// All three are in one folder's tree on one volume, so each move is one rename, and no
/// moment has half an app at `installed`. When `new` cannot be moved in, the old app is
/// moved back. `rename` is [`rename`], or a test's.
///
/// # Errors
///
/// `Err((why, restored))`: `restored` is false only when the old app could not be moved
/// back either, and is still at `previous`.
fn swap_with(
    mut rename: impl FnMut(&Path, &Path) -> io::Result<()>,
    installed: &Path,
    new: &Path,
    previous: &Path,
) -> Result<(), (String, bool)> {
    rename(installed, previous).map_err(|error| {
        (
            format!("{} cannot be replaced: {error}", installed.display()),
            true,
        )
    })?;
    let Err(error) = rename(new, installed) else {
        return Ok(());
    };
    match rename(previous, installed) {
        Ok(()) => Err((
            format!("the update could not be moved into place: {error}; Postil is as it was"),
            true,
        )),
        Err(back) => Err((
            format!(
                "the update could not be moved into place ({error}), nor the previous app \
                 moved back ({back}): it is at {}",
                previous.display()
            ),
            false,
        )),
    }
}

/// `fs::rename`, of two paths.
fn rename(from: &Path, to: &Path) -> io::Result<()> {
    fs::rename(from, to)
}

/// One install: what it installs, over what, with which tools.
struct Install<'a> {
    tools: &'a dyn Tools,
    release: &'a Release,
    host: &'a Host,
    arch: &'a str,
    /// The running version, which names the old app in the Trash.
    running: &'a str,
    /// Whether the app is closing ([`Updater::close`]): held across the swap, so the app
    /// never exits between its two renames, and no swap starts once it is set.
    closing: &'a Mutex<bool>,
}

impl Install<'_> {
    /// Downloads the release, proves it (the module docs' checks), and swaps it for the
    /// host's bundle. Whatever fails, the installed app is left as it was, or put back.
    fn run(&self) -> Result<(), String> {
        let Self { tools, host, .. } = *self;
        let files = downloads(self.release, self.arch)?;
        let folder = host.bundle.parent().ok_or_else(|| NOT_BUNDLED.to_owned())?;

        // Beside the installed app, so the swap is a rename; only this user may look inside.
        let path = folder.join(format!("{WORK_PREFIX}{}", std::process::id()));
        if holds_app(&path) {
            return Err(format!(
                "the previous app is still in {}: move it back first",
                path.display()
            ));
        }

        drop(fs::remove_dir_all(&path));
        let mut work = WorkDir { path, keep: false };
        make_private(&work.path)
            .map_err(|error| format!("{} cannot be written to: {error}", folder.display()))?;
        remove_stale(folder, &work.path, std::time::SystemTime::now());

        let sums =
            fetch(tools, &files.sums)?.ok_or_else(|| format!("{SUMS} is gone from GitHub"))?;
        let sums = String::from_utf8(sums).map_err(|_| format!("{SUMS} is not text"))?;
        let expected = checksum_for(&sums, &files.zip_name)?;

        let zip = work.path.join(&files.zip_name);
        let mut args = curl(&files.zip, 600, MAX_ZIP)?;
        args.push("--output".into());
        args.push((&zip).into());
        args.push((&files.zip).into());
        let ran = tools.run(CURL, &args, Duration::from_secs(620), 0)?;
        if !ran.ok {
            return Err(format!(
                "the update could not be downloaded: {}",
                ran.stderr
            ));
        }

        check_digest(&zip, &expected)?;

        // The zip is not proven yet: whoever published the release wrote it and its checksum
        // alike. `ditto` keeps what it unpacks inside the folder it is given (the test
        // `ditto_keeps_a_hostile_zip_inside_its_folder` holds it to that), and what it made
        // is looked at before any other tool reads it.
        let unpacked = work.path.join("unpacked");
        let mut args = words(&["-x", "-k"]);
        args.push((&zip).into());
        args.push((&unpacked).into());
        let ran = tools.run(DITTO, &args, UNPACK_LIMIT, 0)?;
        if !ran.ok {
            return Err(format!("the update could not be unpacked: {}", ran.stderr));
        }

        let app = only_app(&unpacked)?;
        check_size(&app, MAX_UNPACKED, MAX_ENTRIES)?;
        may_install(
            &examine(tools, &app, &host.team)?,
            &host.team,
            self.release.version,
        )?;

        let previous = work.path.join(format!("Postil {}.app", self.running));
        {
            let closing = lock(self.closing);
            if *closing {
                return Err("Postil is closing: the update was not installed".to_owned());
            }

            if let Err((why, restored)) = swap_with(rename, &host.bundle, &app, &previous) {
                work.keep = !restored;

                return Err(why);
            }
        }

        // The update is in place. The old app goes to the Trash under its version's name;
        // one the Trash refuses is removed with the folder.
        drop(tools.trash(&previous));

        Ok(())
    }
}

/// Whether a background check is due: they are on, and the last check that reached GitHub
/// was a day ago or more (or in the future: the clock was set back).
fn background_due(enabled: bool, checked_at: u64, now: u64) -> bool {
    enabled && (checked_at > now || now - checked_at >= BACKGROUND_EVERY)
}

/// The file that keeps when GitHub was last asked, so a restart does not ask again.
#[derive(Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct Checked {
    checked_at: u64,
}

/// Who asked for a check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Asked {
    /// The engineer, from the menu: GitHub is asked now.
    Manual,
    /// The page, by itself: GitHub is asked only when the setting is on and a check is due.
    Background {
        /// Whether the settings allow background checks.
        enabled: bool,
    },
}

/// An update on offer, as the page shows it.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Offer {
    version: String,
    notes: String,
    /// The release's page on GitHub.
    url: String,
    /// Whether this copy of Postil can install it itself.
    can_install: bool,
    /// Why not, when it cannot: the page then offers the release's page only.
    why: Option<String>,
}

/// What the page is told about updates.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct UpdateView {
    /// The running version.
    current: &'static str,
    /// Whether this reply comes from asking GitHub just now.
    checked: bool,
    /// The newer release, if GitHub named one.
    update: Option<Offer>,
    /// Whether an install is under way: a page loaded meanwhile shows it, and asks again.
    installing: bool,
    /// The version installed over this one, waiting for a relaunch.
    installed: Option<String>,
}

#[derive(Default)]
struct Known {
    /// The latest release, when it is newer than the running version.
    release: Option<Release>,
    /// The running app as a host, as last found. Kept from check to check when it is a host
    /// or refused for good ([`Refused::lasting`]), and asked again otherwise. Set together
    /// with the first `release`, so an offer never stands without it.
    host: Option<Result<Host, Refused>>,
    /// The release installed over the running app.
    installed: Option<Version>,
    /// When a background check last tried to reach GitHub.
    tried: Option<Instant>,
    /// When GitHub was last reached (Unix seconds), also kept in the state file: a file that
    /// cannot be written must not turn the daily check into an hourly one.
    checked_at: u64,
    /// When the helper that reopens the app was last started ([`Updater::relaunch`]).
    relaunch: Option<Instant>,
}

/// The app's updates: what GitHub last said, and the one install at a time.
pub(crate) struct Updater {
    tools: Box<dyn Tools>,
    /// Where [`Checked`] is kept; `None` keeps it for this run only.
    state_file: Option<PathBuf>,
    /// The running program, links followed.
    exe: Option<PathBuf>,
    arch: &'static str,
    /// The running version as it is written, and read as a version.
    running: String,
    current: Option<Version>,
    /// Replaced whole under the lock, so a panic leaves nothing half-written.
    known: Mutex<Known>,
    /// Held across a check and an install, so two never run together. It guards no value.
    working: Mutex<()>,
    /// Whether an install is under way, for the page ([`UpdateView::installing`]).
    installing: AtomicBool,
    /// Whether the app is closing; see [`Install::closing`]. A flag: a panic leaves it whole.
    closing: Mutex<bool>,
}

impl fmt::Debug for Updater {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Updater").finish_non_exhaustive()
    }
}

/// Clears [`Updater::installing`] however the install ends.
struct Installing<'a>(&'a AtomicBool);

impl Drop for Installing<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

impl Updater {
    /// The updater of the running app, with `tools`, keeping its state in `state_file`.
    pub(crate) fn new(tools: Box<dyn Tools>, state_file: Option<PathBuf>) -> Self {
        let exe = std::env::current_exe().and_then(fs::canonicalize).ok();
        Self::of(
            tools,
            state_file,
            exe,
            std::env::consts::ARCH,
            env!("CARGO_PKG_VERSION"),
        )
    }

    fn of(
        tools: Box<dyn Tools>,
        state_file: Option<PathBuf>,
        exe: Option<PathBuf>,
        arch: &'static str,
        current: &str,
    ) -> Self {
        Self {
            tools,
            state_file,
            exe,
            arch,
            running: current.to_owned(),
            current: Version::parse(current),
            known: Mutex::new(Known::default()),
            working: Mutex::new(()),
            installing: AtomicBool::new(false),
            closing: Mutex::new(false),
        }
    }

    /// When GitHub was last reached: the later of what this run saw and what the file says.
    fn checked_at(&self, known: &Known) -> u64 {
        let filed = self
            .state_file
            .as_deref()
            .and_then(|file| fs::read(file).ok())
            .and_then(|bytes| serde_json::from_slice::<Checked>(&bytes).ok())
            .map_or(0, |checked| checked.checked_at);
        filed.max(known.checked_at)
    }

    /// What is known now, without asking anyone.
    pub(crate) fn view(&self) -> UpdateView {
        self.view_of(false)
    }

    fn view_of(&self, checked: bool) -> UpdateView {
        let known = lock(&self.known);
        let update = known.release.as_ref().map(|release| {
            let why = match &known.host {
                Some(Ok(_)) => downloads(release, self.arch).err(),
                Some(Err(refused)) => Some(refused.why.clone()),
                None => Some(NOT_BUNDLED.to_owned()),
            };
            Offer {
                version: release.version.to_string(),
                notes: release.notes.clone(),
                url: release.page(),
                can_install: why.is_none(),
                why,
            }
        });
        UpdateView {
            current: env!("CARGO_PKG_VERSION"),
            checked,
            update,
            installing: self.installing.load(Ordering::SeqCst),
            installed: known.installed.map(|version| version.to_string()),
        }
    }

    /// Asks GitHub for the latest release, at time `now` (Unix seconds). A background check
    /// that is off, not due, or tried within the hour asks nothing and answers with what is
    /// known, as does one made while another check or an install is under way: it never
    /// waits. The engineer's own check waits for a check under way, and answers at once
    /// with what is known while an install is.
    ///
    /// # Errors
    ///
    /// When GitHub cannot be reached or its reply is not a release, in words for the page.
    pub(crate) fn check(&self, asked: Asked, now: u64) -> Result<UpdateView, String> {
        let _one = match asked {
            Asked::Manual => {
                if self.installing.load(Ordering::SeqCst) {
                    return Ok(self.view_of(false));
                }
                lock(&self.working)
            }
            Asked::Background { enabled } => {
                let due = {
                    let known = lock(&self.known);
                    let tried = known.tried.is_some_and(|at| at.elapsed() < RETRY_AFTER);
                    !tried && background_due(enabled, self.checked_at(&known), now)
                };

                let free = match self.working.try_lock() {
                    Ok(one) => Some(one),
                    Err(TryLockError::Poisoned(one)) => Some(one.into_inner()),
                    Err(TryLockError::WouldBlock) => None,
                };
                let Some(one) = free.filter(|_| due) else {
                    return Ok(self.view_of(false));
                };
                lock(&self.known).tried = Some(Instant::now());
                one
            }
        };

        let current = self
            .current
            .ok_or_else(|| "this build's version is not X.Y.Z, so none is newer".to_owned())?;
        let release = latest(&*self.tools)?.filter(|release| release.version > current);

        if let Some(file) = &self.state_file {
            // Not kept in the file: the time is still known for as long as this run lasts.
            drop(crate::files::save_json_relaxed(
                file,
                &Checked { checked_at: now },
            ));
        }

        // Signatures are read only once there is something to install, and what was found
        // before stays in view until the answer is in.
        let kept = lock(&self.known).host.clone().filter(|host| {
            host.as_ref()
                .map_or_else(|refused| refused.lasting, |_| true)
        });
        let host = match (&release, kept) {
            (_, Some(host)) => Some(host),
            (Some(_), None) => Some(find_host(&*self.tools, self.exe.as_deref())),
            (None, None) => None,
        };

        {
            let mut known = lock(&self.known);
            known.checked_at = now;
            known.release = release;
            if host.is_some() {
                known.host = host;
            }
        }

        Ok(self.view_of(true))
    }

    /// Installs the release the last check found over the running app.
    ///
    /// # Errors
    ///
    /// When there is nothing to install, this copy cannot install (see [`find_host`]), the
    /// app is closing, or a step or check of [`Install::run`] fails, in words for the page.
    /// The installed app is then as it was.
    pub(crate) fn install(&self) -> Result<UpdateView, String> {
        let _one = lock(&self.working);

        let (release, host) = {
            let known = lock(&self.known);
            if known.installed.is_some() {
                return Err("The update is installed: relaunch Postil to use it.".to_owned());
            }

            let release = known
                .release
                .clone()
                .ok_or_else(|| "There is no update to install: check for one first.".to_owned())?;
            let host = match known.host.clone() {
                Some(Ok(host)) => host,
                Some(Err(refused)) => return Err(refused.why),
                None => return Err(NOT_BUNDLED.to_owned()),
            };

            (release, host)
        };

        self.installing.store(true, Ordering::SeqCst);
        let installing = Installing(&self.installing);
        Install {
            tools: &*self.tools,
            release: &release,
            host: &host,
            arch: self.arch,
            running: &self.running,
            closing: &self.closing,
        }
        .run()?;

        lock(&self.known).installed = Some(release.version);
        drop(installing);

        Ok(self.view_of(false))
    }

    /// Ends a check or an install under way, as the app closes. A swap that has begun is
    /// waited for, both renames, so the app never exits between them; none begins after.
    /// Then the tool being waited for is killed, which fails the install before its swap,
    /// and its folder is removed.
    pub(crate) fn close(&self) {
        *lock(&self.closing) = true;
        self.tools.close();
    }

    /// Has the updated app opened once this process exits; the page quits next, having
    /// asked about a draft first. Asked again while the helper still waits, it starts no
    /// second one.
    ///
    /// # Errors
    ///
    /// When no update was installed in this run, or the helper that waits cannot be started.
    pub(crate) fn relaunch(&self) -> Result<(), String> {
        let mut known = lock(&self.known);
        let (Some(_), Some(Ok(host))) = (&known.installed, &known.host) else {
            return Err("No update was installed, so there is nothing to relaunch.".to_owned());
        };
        if known
            .relaunch
            .is_some_and(|at| at.elapsed() < RELAUNCH_WAIT)
        {
            return Ok(());
        }

        self.tools
            .relaunch(&host.bundle)
            .map_err(|error| format!("Postil could not be set to reopen: {error}"))?;
        known.relaunch = Some(Instant::now());

        Ok(())
    }
}

#[cfg(test)]
mod tests;
