//! Household state in RAM, persisted through a [`Store`].
//!
//! Every mutation writes its durable record first, then updates RAM. Each
//! user action has one commit point; multi-key clean-up that a power cut can
//! interrupt is finished by [`Service::open`] (spec/02-storage.md).
mod load;
mod state;

mod accounts;
mod codes;
mod collections;
mod conversations;
mod dm;
mod edits;
mod filters;
mod follow_requests;
mod lists;
mod local_tokens;
mod moderation;
mod notifications;
mod oauth;
mod polls;
pub mod query;
pub mod records;
pub mod remote;
pub mod scheduled;
mod server;
pub mod social;
mod statuses;
pub mod transfer;

use crate::codec::{self, Kind};
use crate::ids::{self, IdGen};
use crate::store::{Key, Ns, Store, StoreError};
use records::*;
use std::collections::{BTreeMap, VecDeque};
use std::fmt;

pub use accounts::{NewMember, ProfileUpdate};
pub use codes::{Redemption, CODE_LIFETIME_MS, MAX_CODES_LIVE};
pub use collections::{CollectionUpdate, NewCollection};
pub use conversations::Conversation;
pub use dm::{Held, UserKeyRec, LOCKED_TEXT};
pub use edits::StatusEdit;
pub use filters::{filter_context_bit, FilterMatch};
pub use lists::ListUpdate;
pub use local_tokens::{
    LocalKind, LocalTokenRec, LOCAL_APP, MAX_API_KEYS, MAX_API_KEYS_PER_ACCOUNT, MAX_API_KEY_NAME,
};
pub use moderation::{AdminAction, NewReport};
pub use oauth::{parse_scopes, AuthCodeGrant, Principal, KNOWN_SCOPES, OOB};
pub use polls::NewPoll;
pub use server::ServerUpdate;
pub use statuses::NewStatus;

/// One bit per household account; persisted poll integers use postcard varints.
pub type AccountMask = u32;

pub const MAX_ACCOUNTS: usize = 32;
pub const MAX_STATUSES: usize = 4096;
pub const MAX_BOOSTS: usize = 2048;
pub const MAX_REACTIONS: usize = 16_384;
pub const MAX_PINS: usize = 5;
pub const MAX_APPS: usize = 32;
pub const MAX_TOKENS: usize = 64;
pub const MAX_TOKENS_PER_ACCOUNT: usize = 8;
pub const MAX_CODES: usize = 16;
pub const MAX_APP_TOKENS: usize = 32;
pub const MAX_NOTIFICATIONS: usize = 512;
pub const MAX_IDEMPOTENCY: usize = 256;
pub const IDEMPOTENCY_MS: u64 = 60 * 60 * 1000;
/// Reports kept in flash. At the limit the oldest resolved one is dropped.
pub const MAX_REPORTS: usize = 32;
pub const MAX_COLLECTIONS_PER_ACCOUNT: usize = 8;
/// Evict before the store passes this fraction of its entries.
pub const LOW_WATERMARK: f32 = 0.80;
/// Flash write governor (spec/02 "Flash write governor").
pub const GOVERNOR_PER_ACCOUNT_HOUR: u32 = 120;
pub const GOVERNOR_GLOBAL_HOUR: u32 = 600;
const HOUR_MS: u64 = 60 * 60 * 1000;
/// 2: blocks, mutes, conversation mutes, moderation, reports, collections.
/// 3: invite and reset codes (`mm_inv`).
/// 4: edit history (`mm_hist`), polls, follow requests, lists (`mm_list`),
/// filters (`mm_filt`).
/// An older store is upgraded in place at boot (only the marker changes),
/// so older firmware refuses the store instead of misreading new records.
/// 5: local tag preferences, notes, suggestion dismissals and announcements.
/// 6: durable scheduled drafts and the bots scheduler integration.
/// 7: atomic password verifier and sealed DM key.
/// 8: 32 account slots, u32 poll masks, extended slot-key alphabet.
/// 9: bounded durable notifications (`mm_notif`); existing records unchanged.
/// 10: accounts on other servers, their posts and device keys (`mm_remote`).
pub const SCHEMA: u16 = 10;
/// Previous versions kept per edited status, and in all (spec/03).
pub const MAX_REVISIONS_PER_STATUS: u8 = 3;
pub const MAX_REVISIONS: usize = 1024;
pub const MAX_LISTS_PER_ACCOUNT: u8 = 8;
pub const MAX_FILTERS_PER_ACCOUNT: u8 = 8;
pub const MAX_FILTER_KEYWORDS: usize = 4;
pub const MAX_FILTER_STATUSES: usize = 4;
pub const MAX_POLL_OPTIONS: usize = 4;
pub const MAX_POLL_OPTION_CHARS: usize = 50;
pub const POLL_MIN_SECONDS: u64 = 300;
pub const POLL_MAX_SECONDS: u64 = 7 * 24 * 60 * 60;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    NotFound,
    Unauthorized,
    Forbidden(String),
    /// 422: validation failed.
    Invalid(String),
    /// 429: governor or rate limit.
    TooMany(String),
    /// 503: clock invalid, or the store latched unavailable.
    Unavailable(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::NotFound => f.write_str("Record not found"),
            Error::Unauthorized => f.write_str("The access token is invalid"),
            Error::Forbidden(m) | Error::Invalid(m) | Error::TooMany(m) | Error::Unavailable(m) => {
                f.write_str(m)
            }
        }
    }
}

pub type Result<T> = core::result::Result<T, Error>;

pub(crate) fn invalid<T>(message: impl Into<String>) -> Result<T> {
    Err(Error::Invalid(message.into()))
}

#[derive(Debug, Clone)]
pub struct Config {
    /// Host used for `@user@host` mentions and URLs.
    pub host: String,
    pub password_rounds: u32,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            host: "mastomini.local".into(),
            password_rounds: crate::auth::PASSWORD_ROUNDS,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Account {
    pub slot: u8,
    pub rec: AccountRec,
}

#[derive(Debug, Clone)]
pub struct Status {
    pub rec: StatusRec,
    /// Slots of mentioned accounts.
    pub mentions: AccountMask,
    pub tags: Vec<String>,
    pub favourited: AccountMask,
    pub bookmarked: AccountMask,
    pub pinned: AccountMask,
    pub boosted: AccountMask,
    /// Accounts that muted the conversation, recorded on the status they
    /// muted (the thread root when it was still there).
    pub muted: AccountMask,
    pub replies: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ReactionKind {
    Favourite,
    Bookmark,
    Pin,
    /// Conversation mute (`POST /api/v1/statuses/:id/mute`).
    Mute,
}

impl ReactionKind {
    fn prefix(self) -> u8 {
        match self {
            ReactionKind::Favourite => b'f',
            ReactionKind::Bookmark => b'b',
            ReactionKind::Pin => b'p',
            ReactionKind::Mute => b'm',
        }
    }

    fn from_prefix(byte: u8) -> Option<ReactionKind> {
        match byte {
            b'f' => Some(ReactionKind::Favourite),
            b'b' => Some(ReactionKind::Bookmark),
            b'p' => Some(ReactionKind::Pin),
            b'm' => Some(ReactionKind::Mute),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reaction {
    pub kind: ReactionKind,
    pub status: u64,
    pub slot: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum NotificationKind {
    Mention,
    Favourite,
    Reblog,
    Follow,
    /// To every admin; `object` is the report id.
    AdminReport,
    /// To a featured account; `object` is the collection id.
    AddedToCollection,
    /// A poll you made or voted in has ended.
    Poll,
    /// A status you boosted was edited.
    Update,
    /// Someone asked to follow your locked account.
    FollowRequest,
}

impl NotificationKind {
    pub fn as_str(self) -> &'static str {
        match self {
            NotificationKind::Mention => "mention",
            NotificationKind::Favourite => "favourite",
            NotificationKind::Reblog => "reblog",
            NotificationKind::Follow => "follow",
            NotificationKind::AdminReport => "admin.report",
            NotificationKind::AddedToCollection => "added_to_collection",
            NotificationKind::Poll => "poll",
            NotificationKind::Update => "update",
            NotificationKind::FollowRequest => "follow_request",
        }
    }
}

/// Durable event, cached in the bounded RAM ring.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Notification {
    pub id: u64,
    pub kind: NotificationKind,
    pub to: u8,
    pub from: u8,
    pub status: Option<u64>,
    /// Report or collection id, depending on `kind`.
    pub object: Option<u64>,
}

/// A member's view of one direct-message conversation (RAM only, like
/// markers: a restart shows everything as read and nothing as hidden).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ConversationState {
    /// Newest status the member has marked read.
    pub read_up_to: u64,
    /// "Delete": hidden until a newer message arrives.
    pub hidden_up_to: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Marker {
    pub last_read_id: u64,
    pub version: u32,
    pub updated_ms: u64,
}

#[derive(Debug, Clone)]
pub struct Token {
    pub rec: TokenRec,
    pub last_used_ms: u64,
}

#[derive(Debug, Clone)]
struct AuthCode {
    code_hash: [u8; 32],
    app_id: u64,
    slot: u8,
    redirect_uri: String,
    scopes: Vec<String>,
    challenge: Option<String>,
    expires_ms: u64,
    /// The member's secret, unlocked by the password on the sign-in form,
    /// to seal for the token this code turns into.
    secret: Option<Held>,
}

/// App-only tokens from `client_credentials` are ephemeral.
#[derive(Debug, Clone)]
struct AppToken {
    hash: [u8; 32],
    app_id: u64,
    scopes: Vec<String>,
}

#[derive(Debug, Clone, Default)]
struct Governor {
    window_start_ms: u64,
    global: u32,
    per_account: [u32; MAX_ACCOUNTS],
}

/// Fixed-size account table allocated directly on the heap. Building the
/// household must not materialize several large account arrays on the ESP32
/// startup stack. A boxed slice also prevents callers from growing the table.
#[derive(Debug)]
pub struct AccountSlots<T>(Box<[T]>);

impl<T: Default> Default for AccountSlots<T> {
    fn default() -> Self {
        Self(
            std::iter::repeat_with(T::default)
                .take(MAX_ACCOUNTS)
                .collect(),
        )
    }
}

impl<T> std::ops::Deref for AccountSlots<T> {
    type Target = [T];
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<T> std::ops::DerefMut for AccountSlots<T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

/// Everything the server knows, in RAM.
#[derive(Debug, Default)]
pub struct State {
    /// Exact derived read index. Invalidated by durable account/status/follow
    /// mutations and rebuilt lazily in one pass; never a timed/stale cache.
    pub(crate) account_stats: std::cell::RefCell<Option<[query::AccountStats; MAX_ACCOUNTS]>>,
    /// Only enabled inside api::handle, cleared before and after every request.
    pub(crate) rendered_accounts: std::cell::RefCell<Option<BTreeMap<u8, serde_json::Value>>>,
    pub social: BTreeMap<u8, social::SocialRec>,
    pub account_notes: BTreeMap<(u8, u8), social::NoteRec>,
    pub announcements: BTreeMap<u64, social::AnnouncementRec>,
    pub server: ServerRec,
    pub terms: Option<TermsRec>,
    pub provisioned: bool,
    pub accounts: AccountSlots<Option<Account>>,
    pub apps: BTreeMap<u64, AppRec>,
    pub tokens: Vec<Token>,
    app_tokens: VecDeque<AppToken>,
    pub statuses: BTreeMap<u64, Status>,
    pub boosts: BTreeMap<u64, BoostRec>,
    /// Reaction record id -> reaction.
    pub reactions: BTreeMap<u64, Reaction>,
    reaction_ids: BTreeMap<(ReactionKind, u64, u8), u64>,
    pub follows: BTreeMap<(u8, u8), FollowRec>,
    /// (blocker, blocked)
    pub blocks: BTreeMap<(u8, u8), BlockRec>,
    /// (muter, muted)
    pub mutes: BTreeMap<(u8, u8), MuteRec>,
    pub moderation: AccountSlots<Option<AccountModRec>>,
    pub reports: BTreeMap<u64, ReportRec>,
    pub collections: BTreeMap<u64, CollectionRec>,
    /// Invite and password-reset codes, by id.
    pub invites: BTreeMap<u64, CodeRec>,
    /// Previous versions of edited statuses: (status id, 0-2).
    pub history: BTreeMap<(u64, u8), RevisionRec>,
    /// Polls by status id.
    pub polls: BTreeMap<u64, PollRec>,
    /// Polls whose end has been announced (RAM; primed at the first tick).
    pub polls_announced: std::collections::BTreeSet<u64>,
    polls_primed: bool,
    /// None means recompute the next deadline after a poll mutation.
    next_poll_check: Option<u64>,
    /// (requester, locked account)
    pub follow_requests: BTreeMap<(u8, u8), FollowRec>,
    /// (owner slot, 0-7)
    pub lists: BTreeMap<(u8, u8), ListRec>,
    /// (owner slot, 0-7)
    pub filters: BTreeMap<(u8, u8), FilterRec>,
    /// (member slot, conversation root status id)
    pub conversations: BTreeMap<(u8, u64), ConversationState>,
    /// A time set by an admin's browser while the clock isn't synced:
    /// (wall clock ms, platform uptime ms when set). RAM only.
    pub clock_anchor: Option<(u64, u64)>,
    /// Wall clock of the request being handled, for mute expiry.
    pub now_ms: u64,
    pub user_keys: AccountSlots<Option<UserKeyRec>>,
    /// Device seals by their `mm_key` key (`w` + token key suffix).
    pub token_seals: BTreeMap<Key, crate::crypto::Sealed>,
    /// API keys and browser sessions, by token id (local_tokens.rs).
    pub local_tokens: BTreeMap<u64, LocalTokenRec>,
    /// Envelopes of direct messages, by status id.
    pub dms: BTreeMap<u64, crate::crypto::Envelope>,
    /// The caller's unlocked secret, for the current request only.
    pub session: Option<dm::Session>,
    pub notifications: VecDeque<Notification>,
    /// Per account: [home, notifications].
    pub markers: AccountSlots<[Option<Marker>; 2]>,
    codes: Vec<AuthCode>,
    lockouts: Vec<(String, u32, u64)>,
    idempotency: VecDeque<(u8, String, u64, u64)>,
    governor: Governor,
    pub evictions: u64,
    pub repairs: u64,
}

pub fn bit(slot: u8) -> AccountMask {
    1 << slot
}

// Preserve schema 7's 0-f keys; g-v extends slots without exceeding NVS's
// 15-byte key limit (reaction keys already use all 15 bytes).
fn slot_digit(slot: u8) -> u8 {
    b"0123456789abcdefghijklmnopqrstuv"[slot as usize]
}

fn parse_slot(byte: u8) -> Option<u8> {
    b"0123456789abcdefghijklmnopqrstuv"
        .iter()
        .position(|b| *b == byte)
        .map(|n| n as u8)
}

fn hex(slot: u8) -> u8 {
    b"0123456789abcdef"[(slot & 15) as usize]
}

fn unhex(byte: u8) -> Option<u8> {
    (byte as char).to_digit(16).map(|d| d as u8)
}

pub(crate) mod keys {
    use super::*;

    pub fn schema() -> Key {
        Key::new("schema").expect("static key")
    }
    pub fn server() -> Key {
        Key::new("server").expect("static key")
    }
    pub fn led_phrase() -> Key {
        Key::new("led_phrase").expect("static key")
    }
    pub fn terms() -> Key {
        Key::new("terms").expect("static key")
    }
    pub fn account(slot: u8) -> Key {
        Key::from_parts(&[b"a", &[slot_digit(slot)]]).expect("static key")
    }
    pub fn app(id: u64) -> Key {
        Key::from_parts(&[b"p", &ids::b32(id)]).expect("fits")
    }
    pub fn token(hash: &[u8; 32]) -> Key {
        let mut part = [0u8; 14];
        for (i, byte) in hash.iter().take(7).enumerate() {
            part[2 * i] = hex(byte >> 4);
            part[2 * i + 1] = hex(byte & 15);
        }
        Key::from_parts(&[b"t", &part]).expect("fits")
    }
    pub fn status(id: u64) -> Key {
        Key::from_parts(&[b"s", &ids::b32(id)]).expect("fits")
    }
    pub fn boost(id: u64) -> Key {
        Key::from_parts(&[b"r", &ids::b32(id)]).expect("fits")
    }
    pub fn reaction(kind: ReactionKind, status: u64, slot: u8) -> Key {
        Key::from_parts(&[&[kind.prefix()], &ids::b32(status), &[slot_digit(slot)]]).expect("fits")
    }
    pub fn follow(src: u8, dst: u8) -> Key {
        Key::from_parts(&[b"F", &[slot_digit(src)], &[slot_digit(dst)]]).expect("fits")
    }
    pub fn block(src: u8, dst: u8) -> Key {
        Key::from_parts(&[b"B", &[slot_digit(src)], &[slot_digit(dst)]]).expect("fits")
    }
    pub fn mute(src: u8, dst: u8) -> Key {
        Key::from_parts(&[b"M", &[slot_digit(src)], &[slot_digit(dst)]]).expect("fits")
    }
    pub fn account_mod(slot: u8) -> Key {
        Key::from_parts(&[b"m", &[slot_digit(slot)]]).expect("fits")
    }
    pub fn report(id: u64) -> Key {
        Key::from_parts(&[b"R", &ids::b32(id)]).expect("fits")
    }
    pub fn collection(id: u64) -> Key {
        Key::from_parts(&[b"c", &ids::b32(id)]).expect("fits")
    }
    pub fn user_key(slot: u8) -> Key {
        Key::from_parts(&[b"k", &[slot_digit(slot)]]).expect("fits")
    }
    /// What kind of local token (API key, browser session) a token is, in
    /// the token namespace beside it.
    pub fn local_token(token_id: u64) -> Key {
        Key::from_parts(&[b"k", &ids::b32(token_id)]).expect("fits")
    }
    /// The device seal for a token: `w` + the token key's suffix.
    pub fn token_seal(hash: &[u8; 32]) -> Key {
        let token = token(hash);
        Key::from_parts(&[b"w", &token.as_str().as_bytes()[1..]]).expect("fits")
    }
    pub fn dm(id: u64) -> Key {
        Key::from_parts(&[b"d", &ids::b32(id)]).expect("fits")
    }
    pub fn code(id: u64) -> Key {
        Key::from_parts(&[b"i", &ids::b32(id)]).expect("fits")
    }
    pub fn revision(status: u64, n: u8) -> Key {
        Key::from_parts(&[b"h", &ids::b32(status), &[b'0' + n]]).expect("fits")
    }
    pub fn poll(status: u64) -> Key {
        Key::from_parts(&[b"o", &ids::b32(status)]).expect("fits")
    }
    pub fn follow_request(src: u8, dst: u8) -> Key {
        Key::from_parts(&[b"Q", &[slot_digit(src)], &[slot_digit(dst)]]).expect("fits")
    }
    pub fn list(slot: u8, n: u8) -> Key {
        Key::from_parts(&[b"l", &[slot_digit(slot)], &[hex(n)]]).expect("fits")
    }
    pub fn filter(slot: u8, n: u8) -> Key {
        Key::from_parts(&[b"x", &[slot_digit(slot)], &[hex(n)]]).expect("fits")
    }
}

pub struct Service<S: Store> {
    pub led_phrase: String,
    pub scheduling: scheduled::Scheduling,
    /// Accounts on other servers (remote.rs).
    pub remote: remote::Remote,
    store: S,
    pub state: State,
    ids: IdGen,
    pub config: Config,
    latched: Option<String>,
}

fn load(store: &mut impl Store, ns: Ns) -> core::result::Result<Vec<(Key, Vec<u8>)>, StoreError> {
    let mut out = Vec::new();
    store.for_each(ns, &mut |key, value| {
        out.push((*key, value.to_vec()));
        Ok(())
    })?;
    Ok(out)
}

fn corrupt(key: &Key, what: impl fmt::Display) -> StoreError {
    StoreError::Corrupt(format!("{key}: {what}"))
}

impl<S: Store> Service<S> {
    /// Boot: enumerate the store, rebuild RAM state, repair interrupted
    /// multi-key operations, then check invariants. Never formats.
    pub fn open(store: S, config: Config) -> core::result::Result<Self, StoreError> {
        let mut service = Service {
            led_phrase: String::new(),
            scheduling: Default::default(),
            remote: Default::default(),
            store,
            state: State::default(),
            ids: IdGen::default(),
            config,
            latched: None,
        };
        service.reload()?;
        Ok(service)
    }

    /// Rebuild everything in RAM from the store, as at boot (schema upgrade,
    /// repairs, invariants). `open` uses it; so does a restore, which writes
    /// a whole household into the store and then reloads it in place.
    pub fn reload(&mut self) -> core::result::Result<(), StoreError> {
        let (state, idgen, led_phrase, upgrade_schema) = Self::build(&mut self.store)?;
        self.state = state;
        self.ids = idgen;
        self.led_phrase = led_phrase;
        self.scheduling = Default::default();
        self.latched = None;
        self.load_social()?;
        self.load_scheduled()?;
        self.load_notifications()?;
        self.load_remote()?;
        self.check_invariants()?;
        if upgrade_schema {
            self.store.set(
                Ns::Cfg,
                &keys::schema(),
                &codec::encode(Kind::Schema, &SCHEMA)?,
            )?;
        }
        Ok(())
    }

    /// Fail closed if RAM state breaks a bound or an internal link.
    pub fn check_invariants(&self) -> core::result::Result<(), StoreError> {
        let s = &self.state;
        let fail = |what: &str| Err(StoreError::Corrupt(format!("invariant: {what}")));
        if s.statuses.len() > MAX_STATUSES
            || s.reports.len() > MAX_REPORTS
            || s.collections.len() > MAX_COLLECTIONS_PER_ACCOUNT * MAX_ACCOUNTS
            || s.boosts.len() > MAX_BOOSTS
            || s.reactions.len() > MAX_REACTIONS
            || s.apps.len() > MAX_APPS
            || s.tokens.len() > MAX_TOKENS + MAX_API_KEYS
            || s.invites.len() > MAX_CODES_LIVE
            || s.notifications.len() > MAX_NOTIFICATIONS
            || s.history.len() > MAX_REVISIONS
        {
            return fail("capacity exceeded");
        }
        let mut usernames: Vec<&str> = s
            .active_accounts()
            .map(|a| a.rec.username.as_str())
            .collect();
        usernames.sort_unstable();
        if usernames
            .windows(2)
            .any(|w| w[0].eq_ignore_ascii_case(w[1]))
        {
            return fail("duplicate username");
        }
        if s.provisioned
            && !s
                .active_accounts()
                .any(|a| a.rec.role == Role::Owner && !a.rec.disabled)
        {
            return fail("no enabled owner");
        }
        for (id, reaction) in &s.reactions {
            if s.reaction_ids
                .get(&(reaction.kind, reaction.status, reaction.slot))
                != Some(id)
            {
                return fail("reaction index");
            }
        }
        Ok(())
    }

    pub fn store(&mut self) -> &mut S {
        &mut self.store
    }

    pub fn into_store(self) -> S {
        self.store
    }

    pub fn latched(&self) -> Option<&str> {
        self.latched.as_deref()
    }

    pub fn last_id(&self) -> u64 {
        self.ids.last()
    }

    pub(crate) fn next_id(&mut self, now_ms: u64) -> Result<u64> {
        self.ids.next(now_ms).ok_or_else(|| {
            Error::Unavailable("Status ID space exhausted or clock out of range".into())
        })
    }

    /// Record the wall clock of the request being handled (mute expiry).
    pub fn tick(&mut self, now_ms: u64) {
        self.state.now_ms = now_ms;
        self.announce_polls(now_ms);
    }

    fn map_store_error(&mut self, e: StoreError) -> Error {
        match e {
            StoreError::Full => Error::Invalid("The server's storage is full".into()),
            StoreError::BadKey | StoreError::ValueTooLarge => {
                Error::Invalid(format!("Record rejected by storage: {e}"))
            }
            StoreError::Io(_) | StoreError::Corrupt(_) => {
                let message = format!("Storage failure, restart required: {e}");
                self.latched = Some(message.clone());
                Error::Unavailable(message)
            }
        }
    }

    /// Refuse writes after a storage failure until restart.
    pub(crate) fn writable(&self) -> Result<()> {
        if self.ids.last() == u64::MAX {
            return Err(Error::Unavailable("Status ID space exhausted".into()));
        }
        match &self.latched {
            Some(message) => Err(Error::Unavailable(message.clone())),
            None => Ok(()),
        }
    }

    pub(crate) fn put<T: serde::Serialize>(
        &mut self,
        ns: Ns,
        key: &Key,
        kind: Kind,
        value: &T,
    ) -> Result<()> {
        if matches!(
            kind,
            Kind::Account | Kind::AccountWithKey | Kind::Status | Kind::Follow | Kind::Block
        ) {
            self.state.account_stats.get_mut().take();
        }
        if let Some(cache) = self.state.rendered_accounts.get_mut() {
            cache.clear();
        }
        if let Some(session) = &self.state.session {
            session.clear_cache();
        }
        if kind == Kind::Poll {
            self.state.next_poll_check = None;
        }
        self.writable()?;
        let bytes = codec::encode(kind, value).map_err(|e| self.map_store_error(e))?;
        self.store
            .set(ns, key, &bytes)
            .map_err(|e| self.map_store_error(e))
    }

    pub(crate) fn erase(&mut self, ns: Ns, key: &Key) -> Result<()> {
        if matches!(ns, Ns::Stat | Ns::Acct | Ns::Rel) {
            self.state.account_stats.get_mut().take();
        }
        if ns == Ns::Stat {
            self.state.next_poll_check = None;
        }
        if let Some(cache) = self.state.rendered_accounts.get_mut() {
            cache.clear();
        }
        if let Some(session) = &self.state.session {
            session.clear_cache();
        }
        self.writable()?;
        self.store
            .erase(ns, key)
            .map_err(|e| self.map_store_error(e))
    }

    /// Count one flash-writing action against the hourly budgets.
    pub(crate) fn govern(&mut self, slot: Option<u8>, now_ms: u64) -> Result<()> {
        self.writable()?;
        if now_ms > (u64::MAX >> 16) {
            return Err(Error::Unavailable("Clock out of range".into()));
        }
        let g = &mut self.state.governor;
        if now_ms >= g.window_start_ms.saturating_add(HOUR_MS) || now_ms < g.window_start_ms {
            *g = Governor {
                window_start_ms: now_ms,
                ..Governor::default()
            };
        }
        if g.global >= GOVERNOR_GLOBAL_HOUR {
            return Err(Error::TooMany(
                "Too many writes this hour; try again later".into(),
            ));
        }
        if let Some(slot) = slot {
            if g.per_account[slot as usize] >= GOVERNOR_PER_ACCOUNT_HOUR {
                return Err(Error::TooMany(
                    "Too many writes this hour; try again later".into(),
                ));
            }
            g.per_account[slot as usize] += 1;
        }
        g.global += 1;
        Ok(())
    }

    pub fn governor_counts(&self) -> (u32, u64) {
        (
            self.state.governor.global,
            self.state.governor.window_start_ms,
        )
    }

    fn over_watermark(&mut self) -> Result<bool> {
        let stats = self.store.stats().map_err(|e| self.map_store_error(e))?;
        Ok(stats.used_fraction() >= LOW_WATERMARK)
    }

    /// Ring eviction before writing one more record of `kind`
    /// (spec/02 "Eviction").
    pub(crate) fn make_room(&mut self, kind: Room) -> Result<()> {
        for _ in 0..MAX_STATUSES {
            let boosts_full = kind == Room::Boost && self.state.boosts.len() >= MAX_BOOSTS;
            let full = match kind {
                Room::Status => self.state.statuses.len() >= MAX_STATUSES,
                Room::Boost => boosts_full,
                Room::Reaction => self.state.reactions.len() >= MAX_REACTIONS,
            };
            if !full && !self.over_watermark()? {
                return Ok(());
            }
            if boosts_full {
                let oldest = *self.state.boosts.keys().next().ok_or(Error::NotFound)?;
                self.remove_boost(oldest)?;
            } else {
                let victim = self
                    .state
                    .statuses
                    .values()
                    .find(|s| s.pinned == 0)
                    .map(|s| s.rec.id)
                    .ok_or_else(|| Error::Invalid("The server's storage is full".into()))?;
                self.remove_status(victim)?;
            }
            self.state.evictions += 1;
        }
        Err(Error::Invalid("The server's storage is full".into()))
    }

    pub(crate) fn notify(
        &mut self,
        kind: NotificationKind,
        to: u8,
        from: u8,
        status: Option<u64>,
        now_ms: u64,
    ) {
        self.notify_about(kind, to, from, status, None, now_ms);
    }

    /// Would `to` accept a notification from `from` (about `status`)?
    /// Blocks, notification mutes, muted threads, suspended senders, and
    /// silenced senders `to` doesn't follow all say no.
    pub fn wants_notification(&self, to: u8, from: u8, status: Option<u64>) -> bool {
        let s = &self.state;
        if to == from || s.blocked_either(to, from) || s.suspended(from) {
            return false;
        }
        if s.mute(to, from).is_some_and(|m| m.notifications) {
            return false;
        }
        if s.silenced(from) && !s.follows(to, from) {
            return false;
        }
        status.is_none_or(|id| !self.thread_muted(to, id))
    }

    pub(crate) fn notify_about(
        &mut self,
        kind: NotificationKind,
        to: u8,
        from: u8,
        status: Option<u64>,
        object: Option<u64>,
        now_ms: u64,
    ) {
        let staff = kind == NotificationKind::AdminReport;
        // The one notification about your own post: your poll ended.
        let own_poll = kind == NotificationKind::Poll && to == from;
        if (to == from && !own_poll)
            || (!staff && !own_poll && !self.wants_notification(to, from, status))
        {
            return;
        }
        let Some(id) = self.ids.next(now_ms) else {
            return;
        };
        let notification = Notification {
            id,
            kind,
            to,
            from,
            status,
            object,
        };
        // The parent action has already committed. Do not report it as failed
        // (clients may retry it); latch subsequent writes on any delivery error.
        if let Err(error) = self.persist_notification(notification) {
            self.latched = Some(format!(
                "Notification storage failure, restart required: {error}"
            ));
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Room {
    Status,
    Boost,
    Reaction,
}

#[cfg(test)]
mod tests;
