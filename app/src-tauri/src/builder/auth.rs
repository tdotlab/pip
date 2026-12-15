//! Sign in with ChatGPT, the flow OpenAI offers open-source local apps for
//! using a person's ChatGPT plan (developers.openai.com/siwc, "token sharing
//! for open-source apps").
//!
//! The first sign-in registers Pip as the person's own client: the browser
//! goes to the authorize endpoint with `client_id=dynamic_agent_client`, and
//! the callback returns an issued client ID (`oaiapp_...`) that is kept and
//! reused. The code comes back to a listener on `127.0.0.1`, is exchanged with
//! PKCE (no secret), and the ID token is checked against OpenAI's keys before
//! anything is saved. Tokens live in one file under `%APPDATA%\pip\builder`,
//! encrypted for the Windows user with DPAPI.

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use jsonwebtoken::{Algorithm, DecodingKey, Validation, jwk::JwkSet};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The audience every token is requested for, also when the API is faked.
pub const RESOURCE: &str = "https://api.openai.com/v1";
const SCOPE: &str = "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
/// Without this granted scope the tokens cannot be used on the plan.
const PLAN_SCOPE: &str = "chatgpt.tokens.use.direct";
const AGENT_NAME: &str = "Pip";
const DYNAMIC_CLIENT: &str = "dynamic_agent_client";
const CALLBACK_PATH: &str = "/auth/callback";
/// How long a sign-in waits for the browser.
const LOGIN_TIMEOUT: Duration = Duration::from_secs(30 * 60);
/// Refresh this long before the access token runs out.
const REFRESH_MARGIN: u64 = 120;

/// Where Pip talks to. Tests point these at a local fake.
#[derive(Clone, Debug)]
pub struct Endpoints {
    pub issuer: String,
    pub authorize: String,
    pub token: String,
    pub jwks: String,
    pub discovery: String,
    /// Base of the Responses API, without a trailing slash.
    pub api: String,
    /// ID tokens signed with anything else are refused.
    pub algorithms: Vec<Algorithm>,
}

impl Endpoints {
    pub fn openai() -> Endpoints {
        let issuer = "https://auth.openai.com".to_string();
        Endpoints {
            authorize: format!("{issuer}/api/accounts/authorize"),
            token: format!("{issuer}/api/accounts/oauth/token"),
            jwks: format!("{issuer}/.well-known/jwks.json"),
            discovery: format!("{issuer}/.well-known/openid-configuration"),
            issuer,
            api: RESOURCE.to_string(),
            algorithms: vec![Algorithm::RS256],
        }
    }
}

pub fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(20)))
        .timeout_recv_response(Some(Duration::from_secs(120)))
        .http_status_as_error(false)
        .user_agent(format!("{}/{} (+https://github.com/tdotlab/pip)", pip_core::APP_NAME, pip_core::APP_VERSION))
        .build()
        .into()
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

// --- What is saved -------------------------------------------------------------

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Saved {
    /// This computer's stable `ext_agent_host_id`.
    pub host_id: String,
    /// One per ChatGPT account (and workspace) Pip was registered with.
    pub accounts: Vec<Account>,
    /// The issued client ID of the account in use.
    pub active: Option<String>,
    /// The "You're using your ChatGPT plan" note was shown.
    pub welcomed: bool,
    /// An OpenAI API key, used instead of the ChatGPT sign-in while it is set.
    pub api_key: Option<Secret>,
    /// Where the key goes when it is not OpenAI's: a Chat Completions base
    /// URL such as OpenRouter's, without a trailing slash.
    pub api_base: Option<String>,
}

/// A secret that never prints itself.
#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(transparent)]
pub struct Secret(pub String);

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(..)")
    }
}

/// What an API key looks like. OpenAI's start with `sk-`; other providers'
/// vary, so for them only the length and the absence of spaces are checked.
pub fn check_key_shape(key: &str, other_provider: bool) -> Result<&str> {
    let key = key.trim();
    let plain = (8..=400).contains(&key.len())
        && key.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':' | b'|'));
    if other_provider {
        if !plain {
            bail!("That doesn't look like an API key. It has no spaces or line breaks.");
        }
    } else if !(plain && key.starts_with("sk-") && key.len() >= 20) {
        bail!("That doesn't look like an OpenAI API key. It starts with sk- and has no spaces.");
    }
    Ok(key)
}

/// Check a provider address the person typed. `None` means OpenAI itself
/// (the default, or its own address). Anything else must be https, or http
/// to this computer (a local server), and is kept without a trailing slash.
pub fn normalize_base(url: &str) -> Result<Option<String>> {
    let url = url.trim().trim_end_matches('/');
    if url.is_empty() || url.eq_ignore_ascii_case("https://api.openai.com/v1") {
        return Ok(None);
    }
    if url.bytes().any(|b| b.is_ascii_whitespace() || b.is_ascii_control() || matches!(b, b'?' | b'#' | b'\\')) {
        bail!("That provider address doesn't look right. Example: https://openrouter.ai/api/v1");
    }
    let (scheme, rest) = if url.as_bytes().get(..8).is_some_and(|b| b.eq_ignore_ascii_case(b"https://")) {
        ("https", &url[8..])
    } else if url.as_bytes().get(..7).is_some_and(|b| b.eq_ignore_ascii_case(b"http://")) {
        ("http", &url[7..])
    } else {
        bail!("The provider address must start with https:// (http:// works for this computer only).");
    };
    let authority = rest.split('/').next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        bail!("That provider address doesn't look right. Example: https://openrouter.ai/api/v1");
    }
    let (host, port) = if let Some(inner) = authority.strip_prefix('[') {
        let Some((h, after)) = inner.split_once(']') else {
            bail!("That provider address doesn't look right. Example: https://openrouter.ai/api/v1");
        };
        let port = if after.is_empty() {
            None
        } else if let Some(p) = after.strip_prefix(':') {
            Some(p)
        } else {
            bail!("That provider address doesn't look right. Example: https://openrouter.ai/api/v1");
        };
        (format!("[{h}]"), port)
    } else if let Some((h, p)) = authority.split_once(':') {
        if p.contains(':') {
            bail!("That provider address doesn't look right. Example: https://openrouter.ai/api/v1");
        }
        (h.to_string(), Some(p))
    } else {
        (authority.to_string(), None)
    };
    if host.is_empty() || host == "[]" {
        bail!("That provider address doesn't look right. Example: https://openrouter.ai/api/v1");
    }
    if let Some(p) = port
        && p.parse::<u16>().is_err()
    {
        bail!("That provider address doesn't look right. Example: https://openrouter.ai/api/v1");
    }
    if scheme == "http" && !matches!(host.to_ascii_lowercase().as_str(), "localhost" | "127.0.0.1" | "[::1]") {
        bail!("The provider address must start with https:// (http:// works for this computer only).");
    }
    Ok(Some(format!("{scheme}://{rest}")))
}

/// Keep an API key (already checked with its provider; `base` is the
/// provider's address, `None` for OpenAI). It is used from now on in place
/// of the ChatGPT sign-in, which stays saved.
pub fn set_api_key(store: &Store, lock: &Mutex<()>, key: &str, base: Option<&str>) -> Result<()> {
    let key = check_key_shape(key, base.is_some())?;
    let _guard = lock.lock().unwrap();
    let _file_lock = store.lock_file()?;
    let mut saved = store.load_strict()?;
    if saved.host_id.is_empty() {
        saved.host_id = format!("urn:uuid:{}", uuid_v4());
    }
    saved.api_key = Some(Secret(key.to_string()));
    saved.api_base = base.map(str::to_string);
    store.save(&saved)
}

/// Forget the API key.
pub fn clear_api_key(store: &Store, lock: &Mutex<()>) -> Result<()> {
    let _guard = lock.lock().unwrap();
    let _file_lock = store.lock_file()?;
    let mut saved = store.load_strict()?;
    let (had_key, had_base) = (saved.api_key.take().is_some(), saved.api_base.take().is_some());
    if had_key || had_base {
        store.save(&saved)?;
    }
    Ok(())
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Account {
    pub client_id: String,
    /// The ID token's validated `sub`.
    pub subject: String,
    pub email: Option<String>,
    pub name: Option<String>,
    /// The last ID token, sent as `id_token_hint` when signing in again.
    /// Cleared on sign-out.
    pub hint: Option<String>,
    /// None after signing out or when they stopped working; the
    /// registration itself is kept.
    pub tokens: Option<Tokens>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Tokens {
    pub access_token: String,
    pub refresh_token: String,
    pub scopes: Vec<String>,
    /// Unix seconds.
    pub expires_at: u64,
}

impl Tokens {
    pub fn plan_enabled(&self) -> bool {
        self.scopes.iter().any(|s| s == PLAN_SCOPE)
    }
}

impl Saved {
    pub fn active(&self) -> Option<&Account> {
        let id = self.active.as_deref()?;
        self.accounts.iter().find(|a| a.client_id == id)
    }
    fn active_mut(&mut self) -> Option<&mut Account> {
        let id = self.active.clone()?;
        self.accounts.iter_mut().find(|a| a.client_id == id)
    }
}

/// The credential file. On Windows its bytes are DPAPI-encrypted for the
/// current user; elsewhere it is plain JSON readable only by its owner.
pub struct Store {
    path: PathBuf,
}

impl Store {
    pub fn new(dir: &Path) -> Store {
        Store { path: dir.join("chatgpt.bin") }
    }

    /// Acquire a blocking cross-process OS lock protecting `chatgpt.bin`.
    pub fn lock_file(&self) -> Result<std::fs::File> {
        let lock_path = self.path.with_extension("lock");
        if let Some(dir) = lock_path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)
            .with_context(|| format!("opening {}", lock_path.display()))?;
        file.lock().with_context(|| format!("locking {}", lock_path.display()))?;
        Ok(file)
    }

    /// Strictly read saved state: returns empty `Saved` ONLY when missing,
    /// propagating I/O, DPAPI, or JSON errors so callers never wipe accounts.
    pub fn load_strict(&self) -> Result<Saved> {
        let data = match std::fs::read(&self.path) {
            Ok(d) => d,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Saved::default());
            }
            Err(e) => return Err(e).with_context(|| format!("reading {}", self.path.display())),
        };
        let plain = unprotect(&data)?;
        let s: Saved = serde_json::from_slice(&plain).context("reading Pip's saved ChatGPT sign-in")?;
        Ok(s)
    }

    /// Ensure `host_id` exists and is persisted to disk before starting first login.
    pub fn ensure_host_id(&self, lock: &Mutex<()>) -> Result<Saved> {
        let _guard = lock.lock().unwrap();
        let _file_lock = self.lock_file()?;
        let mut s = self.load_strict()?;
        if s.host_id.is_empty() {
            s.host_id = format!("urn:uuid:{}", uuid_v4());
            self.save(&s)?;
        }
        Ok(s)
    }

    /// The saved state, or a fresh one with a new host ID (non-mutating read for status).
    pub fn load(&self) -> Saved {
        let mut s = self.load_strict().unwrap_or_default();
        if s.host_id.is_empty() {
            s.host_id = format!("urn:uuid:{}", uuid_v4());
        }
        s
    }

    pub fn save(&self, s: &Saved) -> Result<()> {
        let bytes = protect(&serde_json::to_vec(s)?)?;
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut n = 0u64;
        let tmp = loop {
            let candidate = self.path.with_extension(format!("tmp.{}-{n}", random_id("save")));
            if !candidate.exists() {
                break candidate;
            }
            n += 1;
        };
        if let Err(e) = write_private(&tmp, &bytes)
            .and_then(|()| std::fs::rename(&tmp, &self.path).with_context(|| format!("saving {}", self.path.display())))
        {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
        Ok(())
    }
}

#[cfg(unix)]
fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    Ok(())
}

#[cfg(not(unix))]
fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(path)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    Ok(())
}

#[cfg(windows)]
fn dpapi(data: &[u8], encrypt: bool) -> Result<Vec<u8>> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    };
    let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
    let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
    // SAFETY: `input` points at `data` for the call; DPAPI allocates `out`,
    // which is copied and then released with LocalFree.
    unsafe {
        let ok = if encrypt {
            CryptProtectData(
                &input,
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        } else {
            CryptUnprotectData(
                &input,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        if ok == 0 || out.pbData.is_null() {
            bail!("Windows could not {} Pip's ChatGPT sign-in", if encrypt { "protect" } else { "read" });
        }
        let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(out.pbData as _);
        Ok(v)
    }
}

#[cfg(windows)]
fn protect(data: &[u8]) -> Result<Vec<u8>> {
    dpapi(data, true)
}
#[cfg(windows)]
fn unprotect(data: &[u8]) -> Result<Vec<u8>> {
    dpapi(data, false)
}
#[cfg(not(windows))]
fn protect(data: &[u8]) -> Result<Vec<u8>> {
    Ok(data.to_vec())
}
#[cfg(not(windows))]
fn unprotect(data: &[u8]) -> Result<Vec<u8>> {
    Ok(data.to_vec())
}

// --- Small helpers -------------------------------------------------------------

fn random_bytes<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    getrandom::fill(&mut b).expect("the system random source failed");
    b
}

fn random_token() -> String {
    URL_SAFE_NO_PAD.encode(random_bytes::<32>())
}

/// A short random ID such as `thr_3f9c...`, for conversations and turns.
pub fn random_id(prefix: &str) -> String {
    let hex: String = random_bytes::<12>().iter().map(|b| format!("{b:02x}")).collect();
    format!("{prefix}_{hex}")
}

fn uuid_v4() -> String {
    let mut b = random_bytes::<16>();
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32])
}

pub fn pkce_challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < b.len() => {
                match u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or("zz"), 16) {
                    Ok(v) => {
                        out.push(v);
                        i += 2;
                    }
                    Err(_) => out.push(b'%'),
                }
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn parse_query(q: &str) -> Vec<(String, String)> {
    q.split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            (decode(k), decode(v))
        })
        .collect()
}

fn get<'a>(q: &'a [(String, String)], key: &str) -> Option<&'a str> {
    q.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

/// The error a token or revocation endpoint returned, by its code.
#[derive(Debug)]
pub struct OAuthError {
    pub status: u16,
    pub code: String,
    pub message: String,
}

impl std::fmt::Display for OAuthError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({}): {}", self.code, self.status, self.message)
    }
}
impl std::error::Error for OAuthError {}

fn oauth_error(status: u16, body: &str) -> OAuthError {
    let v: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
    let code = v["error"]
        .as_str()
        .or_else(|| v["error"]["code"].as_str())
        .or_else(|| v["code"].as_str())
        .unwrap_or("http_error")
        .to_string();
    let message = v["error_description"]
        .as_str()
        .or_else(|| v["error"]["message"].as_str())
        .or_else(|| v["detail"].as_str())
        .unwrap_or("")
        .to_string();
    OAuthError { status, code, message }
}

/// Refresh errors after which the tokens are no use and the person signs in again.
fn terminal_refresh_error(code: &str) -> bool {
    matches!(
        code,
        "invalid_grant"
            | "invalid_refresh_token"
            | "token_expired"
            | "refresh_token_expired"
            | "refresh_token_invalidated"
            | "refresh_token_reused"
    )
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    id_token: Option<String>,
    #[serde(default)]
    expires_in: Option<u64>,
    #[serde(default)]
    scope: Option<String>,
}

fn post_form(agent: &ureq::Agent, url: &str, form: &[(&str, &str)]) -> Result<std::result::Result<String, OAuthError>> {
    let mut resp = agent.post(url).header("Accept", "application/json").send_form(form.iter().copied())?;
    let status = resp.status().as_u16();
    let body = resp.body_mut().read_to_string().unwrap_or_default();
    Ok(if (200..300).contains(&status) { Ok(body) } else { Err(oauth_error(status, &body)) })
}

// --- ID token --------------------------------------------------------------------

#[derive(Deserialize)]
struct Claims {
    sub: String,
    #[serde(default)]
    nonce: Option<String>,
    #[serde(default)]
    azp: Option<String>,
    #[serde(default)]
    aud: serde_json::Value,
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    name: Option<String>,
}

pub struct Identity {
    pub subject: String,
    pub email: Option<String>,
    pub name: Option<String>,
}

/// Check the ID token's signature against the issuer's keys, its issuer,
/// audience (the issued client ID), expiry, nbf, azp (when multi-aud) and nonce.
pub fn verify_id_token(token: &str, jwks: &JwkSet, ep: &Endpoints, client_id: &str, nonce: &str) -> Result<Identity> {
    verify_id_token_impl(token, jwks, ep, client_id, Some(nonce))
}

fn verify_id_token_impl(
    token: &str,
    jwks: &JwkSet,
    ep: &Endpoints,
    client_id: &str,
    expected_nonce: Option<&str>,
) -> Result<Identity> {
    let header = jsonwebtoken::decode_header(token).context("reading the ID token")?;
    let jwk = match header.kid.as_deref() {
        Some(kid) => jwks.find(kid),
        None if jwks.keys.len() == 1 => jwks.keys.first(),
        None => None,
    }
    .ok_or_else(|| anyhow!("the ID token was signed with a key OpenAI does not publish"))?;
    let key = DecodingKey::from_jwk(jwk).context("reading OpenAI's signing key")?;
    let mut v = Validation::new(*ep.algorithms.first().unwrap_or(&Algorithm::RS256));
    v.algorithms = ep.algorithms.clone();
    v.validate_nbf = true;
    v.set_issuer(&[&ep.issuer]);
    v.set_audience(&[client_id]);
    let data = jsonwebtoken::decode::<Claims>(token, &key, &v).context("checking the ID token")?;
    if let Some(arr) = data.claims.aud.as_array()
        && arr.len() > 1
        && data.claims.azp.as_deref() != Some(client_id)
    {
        bail!("the ID token was authorized for a different client (azp mismatch)");
    }
    if let Some(nonce) = expected_nonce
        && data.claims.nonce.as_deref() != Some(nonce)
    {
        bail!("the ID token is not from this sign-in (nonce mismatch)");
    }
    Ok(Identity { subject: data.claims.sub, email: data.claims.email, name: data.claims.name })
}

fn fetch_jwks(agent: &ureq::Agent, ep: &Endpoints) -> Result<JwkSet> {
    let mut resp = agent.get(&ep.jwks).call().context("fetching OpenAI's signing keys")?;
    if !resp.status().is_success() {
        bail!("fetching OpenAI's signing keys: HTTP {}", resp.status());
    }
    Ok(resp.body_mut().read_json()?)
}

// --- Sign-in ---------------------------------------------------------------------

/// One sign-in attempt: what the browser opens, and what the callback must match.
pub struct Attempt {
    pub url: String,
    listener: TcpListener,
    redirect_uri: String,
    state: String,
    nonce: String,
    verifier: String,
    /// The issued client ID when signing in again; None for a new registration.
    client_id: Option<String>,
}

/// Start listening and build the authorize URL. `reuse` is the account to sign
/// in again with (its issued client ID); None registers a new one.
pub fn begin(ep: &Endpoints, saved: &Saved, reuse: Option<&Account>, port: u16) -> Result<Attempt> {
    let listener = TcpListener::bind(("127.0.0.1", port))
        .or_else(|_| TcpListener::bind(("127.0.0.1", 0)))
        .context("opening a local port for the sign-in")?;
    let port = listener.local_addr()?.port();
    let redirect_uri = format!("http://127.0.0.1:{port}{CALLBACK_PATH}");
    let (state, nonce, verifier) = (random_token(), random_token(), random_token());
    let mut q: Vec<(&str, String)> = vec![];
    match reuse {
        Some(a) => {
            q.push(("client_id", a.client_id.clone()));
            if let Some(h) = &a.hint {
                q.push(("id_token_hint", h.clone()));
            }
            if let Some(e) = &a.email {
                q.push(("login_hint", e.clone()));
            }
        }
        None => {
            q.push(("client_id", DYNAMIC_CLIENT.into()));
            q.push(("agent_name_hint", AGENT_NAME.into()));
        }
    }
    q.extend([
        ("ext_agent_host_id", saved.host_id.clone()),
        ("response_type", "code".into()),
        ("redirect_uri", redirect_uri.clone()),
        ("scope", SCOPE.into()),
        ("resource", RESOURCE.into()),
        ("state", state.clone()),
        ("nonce", nonce.clone()),
        ("code_challenge_method", "S256".into()),
        ("code_challenge", pkce_challenge(&verifier)),
    ]);
    let query: Vec<String> = q.iter().map(|(k, v)| format!("{k}={}", encode(v))).collect();
    let url = format!("{}?{}", ep.authorize, query.join("&"));
    Ok(Attempt { url, listener, redirect_uri, state, nonce, verifier, client_id: reuse.map(|a| a.client_id.clone()) })
}

/// How a sign-in ended, for the window.
#[derive(Debug, PartialEq)]
pub enum Outcome {
    SignedIn,
    /// The person said no in the browser.
    Declined,
    /// Signed in, but the plan permission was not granted.
    NoPlan,
    Cancelled,
}

pub fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#39;")
}

fn respond(mut s: &TcpStream, status: &str, title: &str, text: &str) {
    let safe_title = html_escape(title);
    let body = format!(
        "<!doctype html><meta charset=utf-8><title>{safe_title}</title>\
<body style=\"font:16px system-ui;background:#121212;color:#ececec;display:grid;place-items:center;height:90vh\">\
<div><h1 style=\"font-size:20px\">{safe_title}</h1><p>{text}</p></div>"
    );
    let _ = write!(
        s,
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\nPragma: no-cache\r\nContent-Security-Policy: default-src 'none'; style-src 'unsafe-inline'\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
}

const MAX_REQUEST_LINE_BYTES: u64 = 8192;
const MAX_HEADER_BYTES: usize = 16384;

/// The request target of one HTTP request (`/auth/callback?code=...`), capped to prevent memory DoS.
fn read_target(s: &TcpStream) -> Option<String> {
    s.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
    let mut reader = BufReader::new(s);
    let mut line = String::new();
    let n = (&mut reader).take(MAX_REQUEST_LINE_BYTES + 1).read_line(&mut line).ok()?;
    if n == 0 || n as u64 > MAX_REQUEST_LINE_BYTES || !line.ends_with('\n') {
        return None;
    }
    // Drain request headers cleanly before responding so Winsock does not RST.
    let mut header_bytes = 0usize;
    loop {
        let mut hdr = String::new();
        let hn = (&mut reader).take(4096).read_line(&mut hdr).ok()?;
        header_bytes += hn;
        if hn == 0 || hdr == "\r\n" || hdr == "\n" || header_bytes > MAX_HEADER_BYTES {
            break;
        }
    }
    let mut parts = line.split_whitespace();
    (parts.next()? == "GET").then_some(())?;
    parts.next().map(str::to_string)
}

/// Wait for the browser to come back, exchange the code and save the account.
/// Runs until it finishes, `cancel` is set, or `LOGIN_TIMEOUT` passes.
pub fn finish(
    attempt: Attempt,
    ep: &Endpoints,
    store: &Store,
    lock: &Mutex<()>,
    cancel: &AtomicBool,
) -> Result<Outcome> {
    attempt.listener.set_nonblocking(true)?;
    let started = Instant::now();
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Ok(Outcome::Cancelled);
        }
        if started.elapsed() > LOGIN_TIMEOUT {
            bail!("the sign-in timed out; try again");
        }
        let stream = match attempt.listener.accept() {
            Ok((s, _)) => s,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(150));
                continue;
            }
            Err(e) => return Err(e.into()),
        };
        stream.set_nonblocking(false)?;
        let Some(target) = read_target(&stream) else {
            respond(&stream, "400 Bad Request", "Invalid request", "Go back to Pip and try again.");
            continue;
        };
        let (path, query) = target.split_once('?').unwrap_or((&target, ""));
        if path != CALLBACK_PATH {
            respond(&stream, "404 Not Found", "Not found", "");
            continue;
        }
        let q = parse_query(query);
        // Something else hitting the port: ignore it and keep waiting.
        if get(&q, "state") != Some(attempt.state.as_str()) {
            respond(&stream, "400 Bad Request", "Not this sign-in", "Go back to Pip and try again.");
            continue;
        }
        let result = complete(&attempt, &q, ep, store, lock, cancel);
        match &result {
            Ok(Outcome::SignedIn) => {
                respond(&stream, "200 OK", "Signed in to Pip", "You can close this tab and go back to Pip.")
            }
            Ok(Outcome::Declined) => {
                respond(&stream, "200 OK", "Sign-in cancelled", "Pip was not given access. You can close this tab.")
            }
            Ok(Outcome::NoPlan) => respond(
                &stream,
                "200 OK",
                "ChatGPT plan use was not allowed",
                "You are signed in, but Pip may not use your ChatGPT plan. Go back to Pip to try again.",
            ),
            Ok(Outcome::Cancelled) => {
                respond(&stream, "200 OK", "Sign-in cancelled", "This sign-in was cancelled in Pip.")
            }
            Err(e) => respond(&stream, "200 OK", "Sign-in failed", &html_escape(&format!("{e:#}"))),
        }
        return result;
    }
}

fn complete(
    a: &Attempt,
    q: &[(String, String)],
    ep: &Endpoints,
    store: &Store,
    lock: &Mutex<()>,
    cancel: &AtomicBool,
) -> Result<Outcome> {
    if cancel.load(Ordering::Relaxed) {
        return Ok(Outcome::Cancelled);
    }
    if let Some(err) = get(q, "error") {
        if err == "access_denied" {
            return Ok(Outcome::Declined);
        }
        bail!("{err}: {}", get(q, "error_description").unwrap_or(""));
    }
    let code = get(q, "code").ok_or_else(|| anyhow!("the sign-in came back without a code"))?;
    let client_id = match (&a.client_id, get(q, "client_id")) {
        (Some(mine), Some(back)) if mine != back => {
            bail!("the sign-in came back for a different registration; nothing was changed")
        }
        (Some(mine), _) => mine.clone(),
        (None, Some(issued)) if issued != DYNAMIC_CLIENT && !issued.is_empty() => issued.to_string(),
        (None, _) => bail!("OpenAI did not finish registering Pip (no client ID came back); try again"),
    };
    let agent = agent();
    let form = [
        ("grant_type", "authorization_code"),
        ("client_id", client_id.as_str()),
        ("code", code),
        ("code_verifier", a.verifier.as_str()),
        ("redirect_uri", a.redirect_uri.as_str()),
        ("resource", RESOURCE),
    ];
    let body = post_form(&agent, &ep.token, &form)?.map_err(|e| anyhow!("exchanging the sign-in code: {e}"))?;
    let t: TokenResponse = serde_json::from_str(&body).context("reading the token response")?;
    let id_token = t.id_token.clone().ok_or_else(|| anyhow!("OpenAI sent no ID token"))?;
    let refresh_token = t.refresh_token.clone().ok_or_else(|| anyhow!("OpenAI sent no refresh token"))?;
    let jwks = fetch_jwks(&agent, ep)?;
    let who = verify_id_token(&id_token, &jwks, ep, &client_id, &a.nonce)?;

    if cancel.load(Ordering::Relaxed) {
        return Ok(Outcome::Cancelled);
    }
    let _guard = lock.lock().unwrap();
    let _file_lock = store.lock_file()?;
    if cancel.load(Ordering::Relaxed) {
        return Ok(Outcome::Cancelled);
    }
    let mut saved = store.load_strict()?;
    if saved.host_id.is_empty() {
        saved.host_id = format!("urn:uuid:{}", uuid_v4());
    }
    if let Some(old) = saved.accounts.iter().find(|x| x.client_id == client_id)
        && !old.subject.is_empty()
        && old.subject != who.subject
    {
        bail!("that ChatGPT account is not the one this registration belongs to; nothing was changed");
    }
    let tokens = Tokens {
        access_token: t.access_token,
        refresh_token,
        scopes: t.scope.unwrap_or_default().split_whitespace().map(str::to_string).collect(),
        expires_at: now() + t.expires_in.unwrap_or(3600),
    };
    let plan = tokens.plan_enabled();
    let account = Account {
        client_id: client_id.clone(),
        subject: who.subject,
        email: who.email,
        name: who.name,
        hint: Some(id_token),
        tokens: Some(tokens),
    };
    match saved.accounts.iter_mut().find(|x| x.client_id == client_id) {
        Some(x) => *x = account,
        None => saved.accounts.push(account),
    }
    saved.active = Some(client_id);
    // Signing in with ChatGPT is a choice to use the plan.
    saved.api_key = None;
    saved.api_base = None;
    store.save(&saved)?;
    Ok(if plan { Outcome::SignedIn } else { Outcome::NoPlan })
}

// --- Using the tokens ----------------------------------------------------------------

/// Why Builder cannot call the model right now.
#[derive(Debug)]
pub enum NotReady {
    SignedOut,
    NoPlan,
    /// The tokens stopped working; sign in again.
    Expired,
}

impl std::fmt::Display for NotReady {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            NotReady::SignedOut => "Sign in with ChatGPT to use Builder.",
            NotReady::NoPlan => "Pip may not use your ChatGPT plan. Sign in again and allow it.",
            NotReady::Expired => "Your ChatGPT sign-in expired. Sign in again.",
        })
    }
}
impl std::error::Error for NotReady {}

/// Non-secret identity of the credential + endpoint pair active for a turn or UI status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CredentialIdentity {
    ApiKey { api: String, key_hash: String },
    ChatGpt { client_id: String, subject: String },
}

/// Non-secret SHA-256 fingerprint of `(api_base, key)` used to detect key or
/// base-path changes without ever exposing the secret key.
pub fn credential_fingerprint(api: &str, key: &str) -> String {
    let mut h = Sha256::new();
    h.update(api.as_bytes());
    h.update([0]);
    h.update(key.as_bytes());
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// Non-secret identifier for the currently active credential in `Saved`, so
/// frontends invalidate cached models when a key or API base path changes on
/// the same provider host.
pub fn status_credential_id(saved: &Saved, ep: &Endpoints) -> Option<String> {
    if let Some(key) = &saved.api_key {
        let api = saved.api_base.as_deref().unwrap_or(&ep.api);
        return Some(format!("key:{}", credential_fingerprint(api, &key.0)));
    }
    let account = saved.active()?;
    let tokens = account.tokens.as_ref()?;
    if !tokens.plan_enabled() {
        return None;
    }
    Some(format!("chatgpt:{}:{}", account.client_id, account.subject))
}

/// Atomic credential + endpoint snapshot read under the store locks so a
/// concurrent account or provider switch cannot pair a token with a stale URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Credentials {
    pub token: String,
    pub api: String,
    pub via_chat: bool,
    pub identity: CredentialIdentity,
}

/// A valid access token and matching API route for the active account or API key,
/// refreshed first when it is about to run out (or always, with `force`, after
/// the API turned the token down). Refreshes and reads are serialized by `lock`
/// and the store file lock, and rotated refresh tokens are saved every time.
pub fn access_credentials(ep: &Endpoints, store: &Store, lock: &Mutex<()>, force: bool) -> Result<Credentials> {
    let _guard = lock.lock().unwrap();
    let _file_lock = store.lock_file()?;
    let mut saved = store.load_strict()?;
    if let Some(key) = &saved.api_key {
        let (api, via_chat) = match &saved.api_base {
            Some(base) => (base.clone(), true),
            None => (ep.api.clone(), false),
        };
        let identity = CredentialIdentity::ApiKey { api: api.clone(), key_hash: credential_fingerprint(&api, &key.0) };
        return Ok(Credentials { token: key.0.clone(), api, via_chat, identity });
    }
    let account = saved.active_mut().ok_or(NotReady::SignedOut)?;
    let tokens = account.tokens.as_ref().ok_or(NotReady::Expired)?;
    if !tokens.plan_enabled() {
        return Err(NotReady::NoPlan.into());
    }
    let identity =
        CredentialIdentity::ChatGpt { client_id: account.client_id.clone(), subject: account.subject.clone() };
    if !force && tokens.expires_at > now() + REFRESH_MARGIN {
        return Ok(Credentials { token: tokens.access_token.clone(), api: ep.api.clone(), via_chat: false, identity });
    }
    let client_id = account.client_id.clone();
    let expected_subject = account.subject.clone();
    let form = [
        ("grant_type", "refresh_token"),
        ("client_id", client_id.as_str()),
        ("refresh_token", tokens.refresh_token.as_str()),
        ("resource", RESOURCE),
    ];
    let http = agent();
    match post_form(&http, &ep.token, &form)? {
        Ok(body) => {
            let t: TokenResponse = serde_json::from_str(&body).context("reading the refreshed token")?;
            if let Some(ref id_tok) = t.id_token
                && let Ok(jwks) = fetch_jwks(&http, ep)
                && let Ok(who) = verify_id_token_impl(id_tok, &jwks, ep, &client_id, None)
                && (expected_subject.is_empty() || who.subject == expected_subject)
            {
                account.hint = Some(id_tok.clone());
            }
            let old = account.tokens.take().unwrap_or_default();
            let scopes = t.scope.map(|s| s.split_whitespace().map(str::to_string).collect()).unwrap_or(old.scopes);
            let new_tokens = Tokens {
                access_token: t.access_token.clone(),
                refresh_token: t.refresh_token.unwrap_or(old.refresh_token),
                scopes,
                expires_at: now() + t.expires_in.unwrap_or(3600),
            };
            let plan_ok = new_tokens.plan_enabled();
            account.tokens = Some(new_tokens);
            store.save(&saved)?;
            if !plan_ok {
                return Err(NotReady::NoPlan.into());
            }
            Ok(Credentials { token: t.access_token, api: ep.api.clone(), via_chat: false, identity })
        }
        Err(e) if terminal_refresh_error(&e.code) => {
            // The hint stays, so signing in again goes straight to this account.
            account.tokens = None;
            store.save(&saved)?;
            Err(NotReady::Expired.into())
        }
        Err(e) => Err(anyhow!("refreshing the ChatGPT sign-in: {e}")),
    }
}

/// A valid access token for the active account.
#[cfg(test)]
pub fn access_token(ep: &Endpoints, store: &Store, lock: &Mutex<()>, force: bool) -> Result<String> {
    access_credentials(ep, store, lock, force).map(|c| c.token)
}

/// Sign the active account out: revoke its refresh token, then forget the
/// tokens (the registration stays, so signing in again reuses it). Returns
/// whether OpenAI confirmed the revocation.
pub fn sign_out(ep: &Endpoints, store: &Store, lock: &Mutex<()>) -> Result<bool> {
    let _guard = lock.lock().unwrap();
    let _file_lock = store.lock_file()?;
    let mut saved = store.load_strict()?;
    let Some(account) = saved.active_mut() else { return Ok(true) };
    let confirmed = match account.tokens.as_ref().filter(|t| !t.refresh_token.is_empty()) {
        Some(t) => revoke(ep, &account.client_id, &t.refresh_token),
        None => true,
    };
    account.tokens = None;
    account.hint = None;
    saved.active = None;
    store.save(&saved)?;
    Ok(confirmed)
}

fn allowed_revocation_endpoint(ep: &Endpoints, url: &str) -> bool {
    url.starts_with("https://") || (ep.issuer.starts_with("http://127.0.0.1:") && url.starts_with(&ep.issuer))
}

fn revoke(ep: &Endpoints, client_id: &str, refresh_token: &str) -> bool {
    let agent = agent();
    let endpoint = agent
        .get(&ep.discovery)
        .call()
        .ok()
        .and_then(|mut r| r.body_mut().read_json::<serde_json::Value>().ok())
        .and_then(|v| v["revocation_endpoint"].as_str().map(str::to_string))
        .filter(|url| allowed_revocation_endpoint(ep, url));
    let Some(endpoint) = endpoint else { return false };
    let form = [("token", refresh_token), ("token_type_hint", "refresh_token"), ("client_id", client_id)];
    for wait in [0, 1, 3] {
        std::thread::sleep(Duration::from_secs(wait));
        match post_form(&agent, &endpoint, &form) {
            Ok(Ok(_)) => return true,
            Ok(Err(e)) if e.status < 500 => return false,
            _ => {}
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Read;
    use std::sync::Arc;

    #[test]
    fn pkce_matches_the_rfc_example() {
        // RFC 7636, appendix B.
        assert_eq!(
            pkce_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn queries_round_trip() {
        let q = parse_query("code=a%2Bb&state=x+y&scope=openid%20email&empty=");
        assert_eq!(get(&q, "code"), Some("a+b"));
        assert_eq!(get(&q, "state"), Some("x y"));
        assert_eq!(get(&q, "scope"), Some("openid email"));
        assert_eq!(get(&q, "empty"), Some(""));
        assert_eq!(decode(&encode("http://127.0.0.1:1455/auth/callback")), "http://127.0.0.1:1455/auth/callback");
        assert_eq!(decode("100%"), "100%");
    }

    #[test]
    fn host_ids_are_uuid_urns() {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::new(dir.path()).load();
        assert!(s.host_id.starts_with("urn:uuid:"));
        assert_eq!(s.host_id.len(), "urn:uuid:".len() + 36);
        assert_eq!(&s.host_id[23..24], "4");
    }

    #[test]
    fn keys_are_checked_for_shape_and_never_printed() {
        assert!(check_key_shape("  sk-proj-abcdefghijklmnop_QRST-1234  ", false).is_ok());
        for bad in [
            "",
            "sk-short",
            "pk-abcdefghijklmnopqrstuvwx",
            "sk-abcdefghijklmnopqrs tuvwx",
            "sk-abcdefghijklmnopqrstuv
",
        ] {
            // A trailing newline is trimmed, so only the others are refused.
            if bad.trim() == "sk-abcdefghijklmnopqrstuv" {
                assert!(check_key_shape(bad, false).is_ok());
            } else {
                assert!(check_key_shape(bad, false).is_err(), "{bad:?}");
            }
        }
        let saved = Saved { api_key: Some(Secret("sk-secretsecretsecretsecret".into())), ..Default::default() };
        assert!(!format!("{saved:?}").contains("secretsecret"));
    }

    #[test]
    fn an_api_key_stands_in_for_the_sign_in_until_cleared_or_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path());
        let lock = Mutex::new(());
        let ep = Endpoints::openai();
        let key = "sk-test0123456789abcdefghij";

        assert!(access_token(&ep, &store, &lock, false).is_err(), "nothing saved yet");
        assert!(set_api_key(&store, &lock, "nope", None).is_err());
        set_api_key(&store, &lock, &format!(" {key} "), None).unwrap();
        assert_eq!(access_token(&ep, &store, &lock, false).unwrap(), key);
        assert_eq!(access_token(&ep, &store, &lock, true).unwrap(), key, "never refreshed");
        // Not readable as plain JSON on Windows.
        if cfg!(windows) {
            let raw = std::fs::read(dir.path().join("chatgpt.bin")).unwrap();
            assert!(!String::from_utf8_lossy(&raw).contains(key));
        }
        assert!(store.load().host_id.starts_with("urn:uuid:"));

        clear_api_key(&store, &lock).unwrap();
        assert!(store.load().api_key.is_none());
        assert!(access_token(&ep, &store, &lock, false).is_err());
    }

    #[test]
    fn other_providers_keep_their_own_address_and_keys() {
        assert_eq!(normalize_base("").unwrap(), None);
        assert_eq!(normalize_base("https://api.openai.com/v1/").unwrap(), None);
        assert_eq!(
            normalize_base(" https://openrouter.ai/api/v1/ ").unwrap().as_deref(),
            Some("https://openrouter.ai/api/v1")
        );
        assert_eq!(normalize_base("http://localhost:11434/v1").unwrap().as_deref(), Some("http://localhost:11434/v1"));
        for bad in [
            "http://example.com/v1",
            "ftp://x/v1",
            "openrouter.ai/api/v1",
            "https://",
            "https://a b/v1",
            "https://x/v1?k=1",
        ] {
            assert!(normalize_base(bad).is_err(), "{bad:?}");
        }
        assert!(check_key_shape("sk-or-v1-0123456789abcdef", true).is_ok());
        assert!(check_key_shape("LLM|123456789|abcdefghij_klm", true).is_ok());
        assert!(check_key_shape("sk-abc def ghijklmnopqrstuv", true).is_err());
        assert!(check_key_shape("a b", true).is_err());
        assert!(check_key_shape("ollama", true).is_err(), "too short to be a key");

        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path());
        let lock = Mutex::new(());
        set_api_key(&store, &lock, "sk-or-v1-0123456789abcdef", Some("https://openrouter.ai/api/v1")).unwrap();
        assert_eq!(store.load().api_base.as_deref(), Some("https://openrouter.ai/api/v1"));
        set_api_key(&store, &lock, "sk-test0123456789abcdefghij", None).unwrap();
        assert_eq!(store.load().api_base, None, "a new key resets the address");
        set_api_key(&store, &lock, "sk-or-v1-0123456789abcdef", Some("https://openrouter.ai/api/v1")).unwrap();
        clear_api_key(&store, &lock).unwrap();
        assert_eq!(store.load().api_base, None);
    }

    #[test]
    fn normalize_base_blocks_userinfo_http_bypass_and_allows_ipv6_loopback() {
        assert_eq!(normalize_base("http://[::1]:11434/v1").unwrap().as_deref(), Some("http://[::1]:11434/v1"));
        assert_eq!(normalize_base("http://[::1]/v1").unwrap().as_deref(), Some("http://[::1]/v1"));
        assert_eq!(normalize_base("http://LOCALHOST:11434/v1").unwrap().as_deref(), Some("http://LOCALHOST:11434/v1"));
        for bad in [
            "http://localhost:80@attacker.example/v1",
            "http://127.0.0.1:1@attacker.example/v1",
            "http://localhost@attacker.example/v1",
            "https://user:pass@openrouter.ai/api/v1",
            "http://localhost:notaport/v1",
            "http://[::1]:bad/v1",
            "https://openrouter.ai\0/v1",
        ] {
            assert!(normalize_base(bad).is_err(), "accepted unsafe provider base: {bad}");
        }
    }

    #[test]
    fn the_store_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path());
        let mut s = store.load();
        s.accounts.push(Account { client_id: "oaiapp_1".into(), ..Default::default() });
        s.active = Some("oaiapp_1".into());
        store.save(&s).unwrap();
        let back = store.load();
        assert_eq!(back.host_id, s.host_id);
        assert_eq!(back.active().unwrap().client_id, "oaiapp_1");
        // Not readable as plain JSON on Windows.
        if cfg!(windows) {
            assert!(serde_json::from_slice::<Saved>(&std::fs::read(dir.path().join("chatgpt.bin")).unwrap()).is_err());
        }
    }

    #[test]
    fn new_registrations_and_returning_sign_ins_ask_differently() {
        let ep = Endpoints::openai();
        let saved = Saved { host_id: "urn:uuid:h".into(), ..Default::default() };
        let a = begin(&ep, &saved, None, 0).unwrap();
        let q = parse_query(a.url.split_once('?').unwrap().1);
        assert!(a.url.starts_with("https://auth.openai.com/api/accounts/authorize?"));
        assert_eq!(get(&q, "client_id"), Some("dynamic_agent_client"));
        assert_eq!(get(&q, "agent_name_hint"), Some("Pip"));
        assert_eq!(get(&q, "ext_agent_host_id"), Some("urn:uuid:h"));
        assert_eq!(get(&q, "resource"), Some(RESOURCE));
        assert_eq!(get(&q, "code_challenge"), Some(pkce_challenge(&a.verifier).as_str()));
        assert!(get(&q, "redirect_uri").unwrap().starts_with("http://127.0.0.1:"));
        assert!(get(&q, "scope").unwrap().contains("chatgpt.tokens.use.direct"));

        let acct = Account {
            client_id: "oaiapp_9".into(),
            email: Some("a@example.com".into()),
            hint: Some("idt".into()),
            ..Default::default()
        };
        let b = begin(&ep, &saved, Some(&acct), 0).unwrap();
        let q = parse_query(b.url.split_once('?').unwrap().1);
        assert_eq!(get(&q, "client_id"), Some("oaiapp_9"));
        assert_eq!(get(&q, "agent_name_hint"), None);
        assert_eq!(get(&q, "id_token_hint"), Some("idt"));
        assert_eq!(get(&q, "login_hint"), Some("a@example.com"));
        assert_ne!(
            get(&q, "state"),
            parse_query(a.url.split_once('?').unwrap().1).iter().find(|x| x.0 == "state").map(|x| x.1.as_str())
        );
    }

    /// A stand-in for auth.openai.com: it signs with a throwaway symmetric key,
    /// takes one code, rotates one refresh token and accepts revocation.
    fn fake_issuer(id_token: Arc<Mutex<String>>) -> (Endpoints, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let ep = Endpoints {
            issuer: base.clone(),
            authorize: format!("{base}/authorize"),
            token: format!("{base}/token"),
            jwks: format!("{base}/jwks"),
            discovery: format!("{base}/discovery"),
            api: base.clone(),
            algorithms: vec![Algorithm::HS256],
        };
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        std::thread::spawn(move || {
            for s in listener.incoming() {
                let s = s.unwrap();
                let mut r = BufReader::new(&s);
                let mut first = String::new();
                r.read_line(&mut first).unwrap();
                let mut len = 0;
                loop {
                    let mut h = String::new();
                    r.read_line(&mut h).unwrap();
                    if h.trim().is_empty() {
                        break;
                    }
                    if let Some(v) = h.to_ascii_lowercase().strip_prefix("content-length:") {
                        len = v.trim().parse().unwrap();
                    }
                }
                let mut body = vec![0; len];
                r.read_exact(&mut body).unwrap();
                let body = String::from_utf8(body).unwrap();
                let path = first.split_whitespace().nth(1).unwrap().to_string();
                log.lock().unwrap().push(format!("{path} {body}"));
                let form = parse_query(&body);
                let scope = SCOPE;
                let (status, out) = match (path.as_str(), get(&form, "grant_type")) {
                    ("/jwks", _) => (
                        200,
                        json!({"keys": [{"kty": "oct", "kid": "k", "alg": "HS256", "k": URL_SAFE_NO_PAD.encode(FAKE_KEY)}]}),
                    ),
                    ("/token", Some("authorization_code")) if get(&form, "code") == Some("good") => (
                        200,
                        json!({"access_token": "a1", "refresh_token": "r1", "expires_in": 3600, "scope": scope,
                               "id_token": id_token.lock().unwrap().clone()}),
                    ),
                    ("/token", Some("refresh_token")) if get(&form, "refresh_token") == Some("r1") => {
                        (200, json!({"access_token": "a2", "refresh_token": "r2", "expires_in": 3600}))
                    }
                    ("/token", _) => (400, json!({"error": "invalid_grant"})),
                    ("/discovery", _) => (200, json!({"revocation_endpoint": format!("{base}/revoke")})),
                    ("/revoke", _) => (200, json!({})),
                    _ => (404, json!({})),
                };
                let out = out.to_string();
                write!(
                    &s,
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{out}",
                    out.len()
                )
                .unwrap();
            }
        });
        (ep, seen)
    }

    const FAKE_KEY: &[u8] = b"not a secret: the fake issuer in this test";

    fn sign_id_token(ep: &Endpoints, audience: &str, nonce: &str) -> String {
        let mut header = jsonwebtoken::Header::new(Algorithm::HS256);
        header.kid = Some("k".into());
        let claims = json!({"iss": ep.issuer, "aud": audience, "sub": "user-1", "nonce": nonce,
                            "email": "a@example.com", "exp": now() + 600});
        jsonwebtoken::encode(&header, &claims, &jsonwebtoken::EncodingKey::from_secret(FAKE_KEY).unwrap()).unwrap()
    }

    /// The browser coming back to the loopback listener.
    fn visit(url: String) -> std::thread::JoinHandle<u16> {
        std::thread::spawn(move || agent().get(&url).call().unwrap().status().as_u16())
    }

    #[test]
    fn signs_in_refreshes_expires_and_signs_out_against_a_fake_issuer() {
        let id_token = Arc::new(Mutex::new(String::new()));
        let (ep, seen) = fake_issuer(id_token.clone());
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path());
        let saved = store.load();
        store.save(&saved).unwrap();
        let lock = Mutex::new(());
        let cancel = AtomicBool::new(false);

        // An ID token from another sign-in saves nothing.
        let a = begin(&ep, &saved, None, 0).unwrap();
        *id_token.lock().unwrap() = sign_id_token(&ep, "oaiapp_1", "someone else's");
        let browser = visit(format!("{}?code=good&client_id=oaiapp_1&state={}", a.redirect_uri, a.state));
        let err = finish(a, &ep, &store, &lock, &cancel).unwrap_err();
        assert!(err.to_string().contains("nonce"), "{err:#}");
        browser.join().unwrap();
        assert!(store.load().accounts.is_empty());

        // A stray request is turned away; the real callback signs in.
        let a = begin(&ep, &saved, None, 0).unwrap();
        *id_token.lock().unwrap() = sign_id_token(&ep, "oaiapp_1", &a.nonce);
        let stray = visit(format!("{}?code=good&state=wrong", a.redirect_uri));
        let real = format!("{}?code=good&client_id=oaiapp_1&state={}", a.redirect_uri, a.state);
        let verifier = a.verifier.clone();
        let browser = std::thread::spawn(move || {
            assert_eq!(stray.join().unwrap(), 400);
            visit(real).join().unwrap()
        });
        assert_eq!(finish(a, &ep, &store, &lock, &cancel).unwrap(), Outcome::SignedIn);
        assert_eq!(browser.join().unwrap(), 200);
        assert!(seen.lock().unwrap().iter().any(|l| l.contains(&format!("code_verifier={verifier}"))));
        let account = store.load().active().unwrap().clone();
        assert_eq!((account.client_id.as_str(), account.subject.as_str()), ("oaiapp_1", "user-1"));

        // A good token is reused; a forced refresh saves the rotated one.
        assert_eq!(access_token(&ep, &store, &lock, false).unwrap(), "a1");
        assert_eq!(access_token(&ep, &store, &lock, true).unwrap(), "a2");
        assert_eq!(store.load().active().unwrap().tokens.as_ref().unwrap().refresh_token, "r2");

        // The fake only knows r1, so r2 is dead: signed out, registration kept.
        let err = access_token(&ep, &store, &lock, true).unwrap_err();
        assert!(matches!(err.downcast_ref(), Some(NotReady::Expired)), "{err:#}");
        assert!(store.load().active().unwrap().tokens.is_none());

        // Signing out revokes the refresh token and forgets it.
        let a = begin(&ep, &saved, store.load().active(), 0).unwrap();
        *id_token.lock().unwrap() = sign_id_token(&ep, "oaiapp_1", &a.nonce);
        let browser = visit(format!("{}?code=good&state={}", a.redirect_uri, a.state));
        assert_eq!(finish(a, &ep, &store, &lock, &cancel).unwrap(), Outcome::SignedIn);
        browser.join().unwrap();
        assert!(sign_out(&ep, &store, &lock).unwrap());
        assert!(store.load().active().is_none());
        assert_eq!(store.load().accounts.len(), 1);
        assert!(seen.lock().unwrap().iter().any(|l| l.starts_with("/revoke token=r1")));
    }

    #[test]
    fn corrupt_store_fails_load_strict_and_host_id_persists_before_login() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path());
        let lock = Mutex::new(());
        let s = store.ensure_host_id(&lock).unwrap();
        assert!(!s.host_id.is_empty());
        assert_eq!(store.load_strict().unwrap().host_id, s.host_id);

        std::fs::write(dir.path().join("chatgpt.bin"), b"corrupt-bytes").unwrap();
        assert!(store.load_strict().is_err());
        assert_eq!(html_escape("<script>'\"&"), "&lt;script&gt;&#39;&quot;&amp;");
    }

    #[test]
    fn normalize_base_handles_multibyte_utf8_without_panicking() {
        for bad in ["ééééé", "🔥🔥🔥", "éééé", "日本語テスト"] {
            assert!(normalize_base(bad).is_err(), "expected Err for {bad:?}");
        }
    }

    #[test]
    fn access_credentials_never_pairs_token_with_mismatched_route() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path());
        let lock = Mutex::new(());
        let ep = Endpoints::openai();
        let or_key = "or-test-key-1234567890123456";
        let oai_key = "sk-test-openai-key-1234567890123456";
        let or_base = "https://openrouter.ai/api/v1";

        set_api_key(&store, &lock, or_key, Some(or_base)).unwrap();
        let c = access_credentials(&ep, &store, &lock, false).unwrap();
        assert_eq!((c.token.as_str(), c.api.as_str(), c.via_chat), (or_key, or_base, true));

        set_api_key(&store, &lock, oai_key, None).unwrap();
        let c = access_credentials(&ep, &store, &lock, false).unwrap();
        assert_eq!((c.token.as_str(), c.api.as_str(), c.via_chat), (oai_key, ep.api.as_str(), false));

        let done = AtomicBool::new(false);
        std::thread::scope(|s| {
            s.spawn(|| {
                for i in 0..40 {
                    if i % 2 == 0 {
                        set_api_key(&store, &lock, or_key, Some(or_base)).unwrap();
                    } else {
                        set_api_key(&store, &lock, oai_key, None).unwrap();
                    }
                }
                done.store(true, Ordering::Release);
            });
            while !done.load(Ordering::Acquire) {
                let c = access_credentials(&ep, &store, &lock, false).unwrap();
                if c.via_chat {
                    assert_eq!(c.api, or_base);
                    assert_eq!(c.token, or_key, "OpenAI key leaked to third-party provider route");
                } else {
                    assert_eq!(c.api, ep.api);
                    assert_eq!(c.token, oai_key, "third-party key leaked to OpenAI route");
                }
            }
        });
    }
}
