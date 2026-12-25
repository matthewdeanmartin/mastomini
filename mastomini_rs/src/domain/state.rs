//! Read-only questions about the state.
use super::*;

impl State {
    pub fn account(&self, slot: u8) -> Option<&Account> {
        self.accounts
            .get(slot as usize)?
            .as_ref()
            .filter(|a| !a.rec.deleted)
    }

    pub fn active_accounts(&self) -> impl Iterator<Item = &Account> {
        self.accounts.iter().flatten().filter(|a| !a.rec.deleted)
    }

    pub fn account_by_id(&self, id: u64) -> Option<&Account> {
        self.active_accounts().find(|a| a.rec.id == id)
    }

    pub fn account_by_username(&self, username: &str) -> Option<&Account> {
        self.active_accounts()
            .find(|a| a.rec.username.eq_ignore_ascii_case(username))
    }

    pub fn slot_of(&self, account_id: u64) -> Option<u8> {
        self.account_by_id(account_id).map(|a| a.slot)
    }

    pub fn follows(&self, src: u8, dst: u8) -> bool {
        self.follows.contains_key(&(src, dst))
    }

    pub fn blocks(&self, src: u8, dst: u8) -> bool {
        self.blocks.contains_key(&(src, dst))
    }

    /// Either account blocks the other.
    pub fn blocked_either(&self, a: u8, b: u8) -> bool {
        self.blocks(a, b) || self.blocks(b, a)
    }

    /// An unexpired mute of `dst` by `src`.
    pub fn mute(&self, src: u8, dst: u8) -> Option<&MuteRec> {
        self.mutes
            .get(&(src, dst))
            .filter(|m| m.expires_ms.is_none_or(|e| e > self.now_ms))
    }

    /// Should `viewer` not see `author` in timelines, threads and
    /// notifications: blocked either way, or muted by the viewer.
    pub fn hides(&self, viewer: u8, author: u8) -> bool {
        viewer != author
            && (self.blocked_either(viewer, author) || self.mute(viewer, author).is_some())
    }

    /// Moderation state of a live account (all clear if none recorded).
    pub fn moderation(&self, slot: u8) -> AccountModRec {
        let id = self.account(slot).map(|a| a.rec.id);
        self.moderation
            .get(slot as usize)
            .copied()
            .flatten()
            .filter(|m| Some(m.account_id) == id)
            .unwrap_or_default()
    }

    pub fn suspended(&self, slot: u8) -> bool {
        self.moderation(slot).suspended_ms.is_some()
    }

    pub fn silenced(&self, slot: u8) -> bool {
        self.moderation(slot).silenced
    }

    /// Mask of accounts `viewer` blocks, is blocked by, or mutes.
    pub fn hidden_mask(&self, viewer: u8) -> AccountMask {
        (0..MAX_ACCOUNTS as u8)
            .filter(|s| self.hides(viewer, *s))
            .fold(0, |m, s| m | bit(s))
    }

    pub(super) fn mention_mask(&self, ids: &[u64]) -> AccountMask {
        ids.iter()
            .filter_map(|id| self.slot_of(*id))
            .fold(0, |mask, slot| mask | bit(slot))
    }
}
