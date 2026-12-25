//! Building the in-memory state from the store at start.
use super::*;

impl<S: Store> Service<S> {
    /// The boot-time load: state, id generator, LED phrase and whether the
    /// schema marker needs upgrading.
    #[allow(clippy::type_complexity)]
    pub(super) fn build(
        store: &mut S,
    ) -> core::result::Result<(State, IdGen, String, bool), StoreError> {
        let mut state = State::default();
        let mut idgen = IdGen::default();
        let mut upgrade_schema = false;

        match store.get(Ns::Cfg, &keys::schema())? {
            Some(bytes) => {
                let schema: u16 = codec::decode(Kind::Schema, &bytes)?;
                if schema > SCHEMA {
                    return Err(StoreError::Corrupt(format!(
                        "store schema {schema} is newer than this firmware ({SCHEMA}); downgrade refused"
                    )));
                }
                state.provisioned = true;
                if schema < SCHEMA {
                    upgrade_schema = true;
                }
            }
            None => {
                // Without the schema marker the only legitimate leftovers are
                // from an interrupted `provision`: server settings and the
                // owner. Roll those back. Anything else is not ours to erase.
                let cfg = load(store, Ns::Cfg)?;
                let accounts = load(store, Ns::Acct)?;
                let others = Ns::ALL
                    .iter()
                    .filter(|ns| !matches!(ns, Ns::Cfg | Ns::Acct | Ns::Key))
                    .try_fold(0, |n, ns| load(store, *ns).map(|v| n + v.len()))?;
                let only_owner = accounts.len() <= 1
                    && accounts.iter().all(|(_, bytes)| {
                        codec::decode::<AccountRec>(Kind::Account, bytes)
                            .is_ok_and(|a| a.role == Role::Owner)
                    });
                if others > 0 || !only_owner || cfg.iter().any(|(k, _)| *k != keys::server()) {
                    return Err(StoreError::Corrupt(
                        "store has data but no schema record".into(),
                    ));
                }
                for (key, _) in accounts {
                    store.erase(Ns::Acct, &key)?;
                    state.repairs += 1;
                }
                for (key, _) in load(store, Ns::Key)? {
                    store.erase(Ns::Key, &key)?;
                    state.repairs += 1;
                }
                for (key, _) in cfg {
                    store.erase(Ns::Cfg, &key)?;
                    state.repairs += 1;
                }
            }
        }
        if let Some(bytes) = store.get(Ns::Cfg, &keys::server())? {
            state.server = codec::decode(Kind::Server, &bytes)?;
        }
        if let Some(bytes) = store.get(Ns::Cfg, &keys::terms())? {
            state.terms = Some(codec::decode(Kind::Terms, &bytes)?);
        }

        for (key, bytes) in load(store, Ns::Acct)? {
            let (rec, sealed) = if bytes.get(1) == Some(&(Kind::AccountWithKey as u8)) {
                let record: dm::AccountWithKey = codec::decode(Kind::AccountWithKey, &bytes)?;
                if record.key.account_id != record.account.id {
                    return Err(corrupt(&key, "password key belongs to another account"));
                }
                (record.account, Some(record.key))
            } else {
                (codec::decode::<AccountRec>(Kind::Account, &bytes)?, None)
            };
            let k = key.as_str().as_bytes();
            let slot = match k {
                [b'a', h] => parse_slot(*h).ok_or_else(|| corrupt(&key, "bad slot"))?,
                _ => return Err(corrupt(&key, "unexpected key")),
            };
            idgen.observe(rec.id);
            state.accounts[slot as usize] = Some(Account { slot, rec });
            if let Some(sealed) = sealed {
                let key = keys::user_key(slot);
                let bytes = codec::encode(Kind::UserKey, &sealed)?;
                if store.get(Ns::Key, &key)?.as_ref() != Some(&bytes) {
                    store.set(Ns::Key, &key, &bytes)?;
                    state.repairs += 1;
                }
            }
        }

        for (key, bytes) in load(store, Ns::App)? {
            let rec: AppRec = codec::decode(Kind::App, &bytes)?;
            if keys::app(rec.id) != key {
                return Err(corrupt(&key, "id does not match key"));
            }
            idgen.observe(rec.id);
            state.apps.insert(rec.id, rec);
        }

        let mut repairs: Vec<(Ns, Key)> = Vec::new();

        let mut local = Vec::new();
        for (key, bytes) in load(store, Ns::Tok)? {
            if key.as_str().starts_with('k') {
                let rec: LocalTokenRec = codec::decode(Kind::LocalToken, &bytes)?;
                if keys::local_token(rec.token_id) != key {
                    return Err(corrupt(&key, "id does not match key"));
                }
                local.push((key, rec));
                continue;
            }
            let rec: TokenRec = codec::decode(Kind::Token, &bytes)?;
            idgen.observe(rec.id);
            let valid = state
                .account(rec.slot)
                .is_some_and(|a| a.rec.token_epoch == rec.epoch)
                && (rec.app_id == LOCAL_APP || state.apps.contains_key(&rec.app_id));
            if valid {
                state.tokens.push(Token {
                    rec,
                    last_used_ms: 0,
                });
            } else {
                repairs.push((Ns::Tok, key));
            }
        }
        // A local token and its description are two writes: whichever is
        // left without the other (a power cut, a revoked token) goes.
        for (key, rec) in local {
            let live = state
                .tokens
                .iter()
                .any(|t| t.rec.id == rec.token_id && t.rec.app_id == LOCAL_APP);
            if live {
                state.local_tokens.insert(rec.token_id, rec);
            } else {
                repairs.push((Ns::Tok, key));
            }
        }
        let described = &state.local_tokens;
        state.tokens.retain(|t| {
            let orphan = t.rec.app_id == LOCAL_APP && !described.contains_key(&t.rec.id);
            if orphan {
                repairs.push((Ns::Tok, keys::token(&t.rec.hash)));
            }
            !orphan
        });

        let mut envelopes = Vec::new();
        let mut polls = Vec::new();
        for (key, bytes) in load(store, Ns::Stat)? {
            match key.as_str().as_bytes().first() {
                Some(b's') => {
                    let rec: StatusRec = codec::decode(Kind::Status, &bytes)?;
                    idgen.observe(rec.id);
                    if state.account(rec.author).is_none() {
                        repairs.push((Ns::Stat, key));
                        continue;
                    }
                    let tags = crate::text::tags(&rec.text);
                    state.statuses.insert(
                        rec.id,
                        Status {
                            mentions: 0,
                            tags,
                            favourited: 0,
                            bookmarked: 0,
                            pinned: 0,
                            boosted: 0,
                            muted: 0,
                            replies: 0,
                            rec,
                        },
                    );
                }
                Some(b'r') => {
                    let rec: BoostRec = codec::decode(Kind::Boost, &bytes)?;
                    idgen.observe(rec.id);
                    state.boosts.insert(rec.id, rec);
                }
                Some(b'o') => {
                    let poll: PollRec = codec::decode(Kind::Poll, &bytes)?;
                    let id = key
                        .as_str()
                        .get(1..)
                        .and_then(ids::from_b32)
                        .ok_or_else(|| corrupt(&key, "bad status id"))?;
                    polls.push((key, id, poll));
                }
                Some(b'd') => {
                    let envelope: crate::crypto::Envelope = codec::decode(Kind::Dm, &bytes)?;
                    let id = key
                        .as_str()
                        .get(1..)
                        .and_then(ids::from_b32)
                        .ok_or_else(|| corrupt(&key, "bad status id"))?;
                    envelopes.push((key, id, envelope));
                }
                _ => return Err(corrupt(&key, "unexpected key")),
            }
        }
        // The status record is the commit point; an envelope without one
        // is from an interrupted post or delete.
        for (key, id, envelope) in envelopes {
            if state.statuses.contains_key(&id) {
                state.dms.insert(id, envelope);
            } else {
                repairs.push((Ns::Stat, key));
            }
        }
        // Polls are written before their status, too.
        for (key, id, poll) in polls {
            if state.statuses.contains_key(&id) {
                state.polls.insert(id, poll);
            } else {
                repairs.push((Ns::Stat, key));
            }
        }
        // History: a revision is written before the status it came from is
        // overwritten, so one that is not older than the current version is
        // from an interrupted edit (spec/02 "Crash consistency").
        for (key, bytes) in load(store, Ns::Hist)? {
            let rec: RevisionRec = codec::decode(Kind::Revision, &bytes)?;
            let k = key.as_str();
            let parsed = (|| {
                let status = ids::from_b32(k.get(1..14)?)?;
                let n = k.as_bytes().get(14)?.checked_sub(b'0')?;
                (k.len() == 15 && k.starts_with('h') && n < MAX_REVISIONS_PER_STATUS)
                    .then_some((status, n))
            })()
            .ok_or_else(|| corrupt(&key, "unparsable revision key"))?;
            let current_since = state
                .statuses
                .get(&parsed.0)
                .map(|s| s.rec.edited_at_ms.unwrap_or(ids::millis(s.rec.id)));
            match current_since {
                Some(since) if rec.created_ms < since => {
                    state.history.insert(parsed, rec);
                }
                _ => repairs.push((Ns::Hist, key)),
            }
        }
        // Derived fields need every status loaded first.
        let masks: Vec<(u64, AccountMask, Option<u64>)> = state
            .statuses
            .values()
            .map(|s| {
                (
                    s.rec.id,
                    state.mention_mask(&s.rec.mentions),
                    s.rec.in_reply_to_id,
                )
            })
            .collect();
        for (id, mask, parent) in masks {
            if let Some(s) = state.statuses.get_mut(&id) {
                s.mentions = mask;
            }
            if let Some(p) = parent.and_then(|p| state.statuses.get_mut(&p)) {
                p.replies += 1;
            }
        }
        let boosts: Vec<BoostRec> = state.boosts.values().copied().collect();
        for boost in boosts {
            let live = state.account(boost.booster).is_some();
            match state.statuses.get_mut(&boost.target) {
                Some(target) if live && target.boosted & bit(boost.booster) == 0 => {
                    target.boosted |= bit(boost.booster);
                }
                _ => {
                    state.boosts.remove(&boost.id);
                    repairs.push((Ns::Stat, keys::boost(boost.id)));
                }
            }
        }

        for (key, bytes) in load(store, Ns::Rx)? {
            let rec: ReactionRec = codec::decode(Kind::Reaction, &bytes)?;
            let k = key.as_str();
            let parsed = (|| {
                let kind = ReactionKind::from_prefix(*k.as_bytes().first()?)?;
                let status = ids::from_b32(k.get(1..14)?)?;
                let slot = parse_slot(*k.as_bytes().get(14)?)?;
                (k.len() == 15).then_some(Reaction { kind, status, slot })
            })()
            .ok_or_else(|| corrupt(&key, "unparsable reaction key"))?;
            idgen.observe(rec.id);
            let live = state.account(parsed.slot).is_some();
            match state.statuses.get_mut(&parsed.status) {
                Some(status) if live => {
                    let mask = match parsed.kind {
                        ReactionKind::Favourite => &mut status.favourited,
                        ReactionKind::Bookmark => &mut status.bookmarked,
                        ReactionKind::Pin => &mut status.pinned,
                        ReactionKind::Mute => &mut status.muted,
                    };
                    *mask |= bit(parsed.slot);
                    state.reactions.insert(rec.id, parsed);
                    state
                        .reaction_ids
                        .insert((parsed.kind, parsed.status, parsed.slot), rec.id);
                }
                _ => repairs.push((Ns::Rx, key)),
            }
        }

        for (key, bytes) in load(store, Ns::Rel)? {
            let k = key.as_str().as_bytes();
            let (kind, src, dst) = match k {
                [kind @ (b'F' | b'B' | b'M' | b'Q'), s, d] => (
                    *kind,
                    parse_slot(*s).ok_or_else(|| corrupt(&key, "bad slot"))?,
                    parse_slot(*d).ok_or_else(|| corrupt(&key, "bad slot"))?,
                ),
                _ => return Err(corrupt(&key, "unexpected key")),
            };
            let live = state.account(src).is_some() && state.account(dst).is_some() && src != dst;
            match kind {
                b'F' => {
                    let rec: FollowRec = codec::decode(Kind::Follow, &bytes)?;
                    idgen.observe(rec.id);
                    if live {
                        state.follows.insert((src, dst), rec);
                    }
                }
                b'Q' => {
                    let rec: FollowRec = codec::decode(Kind::FollowRequest, &bytes)?;
                    idgen.observe(rec.id);
                    if live {
                        state.follow_requests.insert((src, dst), rec);
                    }
                }
                b'B' => {
                    let rec: BlockRec = codec::decode(Kind::Block, &bytes)?;
                    idgen.observe(rec.id);
                    if live {
                        state.blocks.insert((src, dst), rec);
                    }
                }
                _ => {
                    let rec: MuteRec = codec::decode(Kind::Mute, &bytes)?;
                    idgen.observe(rec.id);
                    if live {
                        state.mutes.insert((src, dst), rec);
                    }
                }
            }
            if !live {
                repairs.push((Ns::Rel, key));
            }
        }
        // A block commits first; the follows and requests it ends are
        // erased after it.
        let blocked: Vec<(u8, u8)> = state.blocks.keys().copied().collect();
        for (a, b) in blocked {
            for (src, dst) in [(a, b), (b, a)] {
                if state.follows.remove(&(src, dst)).is_some() {
                    repairs.push((Ns::Rel, keys::follow(src, dst)));
                }
                if state.follow_requests.remove(&(src, dst)).is_some() {
                    repairs.push((Ns::Rel, keys::follow_request(src, dst)));
                }
            }
        }
        // Authorizing writes the follow, then erases the request.
        let answered: Vec<(u8, u8)> = state
            .follow_requests
            .keys()
            .filter(|pair| state.follows.contains_key(pair))
            .copied()
            .collect();
        for pair in answered {
            state.follow_requests.remove(&pair);
            repairs.push((Ns::Rel, keys::follow_request(pair.0, pair.1)));
        }

        for (key, bytes) in load(store, Ns::Mod)? {
            match key.as_str().as_bytes() {
                [b'm', h] => {
                    let slot = parse_slot(*h).ok_or_else(|| corrupt(&key, "bad slot"))?;
                    let rec: AccountModRec = codec::decode(Kind::AccountMod, &bytes)?;
                    let owner = state.account(slot).map(|a| a.rec.id);
                    if owner == Some(rec.account_id) {
                        state.moderation[slot as usize] = Some(rec);
                    } else {
                        repairs.push((Ns::Mod, key));
                    }
                }
                [b'R', ..] => {
                    let rec: ReportRec = codec::decode(Kind::Report, &bytes)?;
                    if keys::report(rec.id) != key {
                        return Err(corrupt(&key, "id does not match key"));
                    }
                    idgen.observe(rec.id);
                    if state.account(rec.reporter).is_some() && state.account(rec.target).is_some()
                    {
                        state.reports.insert(rec.id, rec);
                    } else {
                        repairs.push((Ns::Mod, key));
                    }
                }
                _ => return Err(corrupt(&key, "unexpected key")),
            }
        }

        for (key, bytes) in load(store, Ns::Coll)? {
            let mut rec: CollectionRec = codec::decode(Kind::Collection, &bytes)?;
            if keys::collection(rec.id) != key {
                return Err(corrupt(&key, "id does not match key"));
            }
            idgen.observe(rec.id);
            for item in &rec.items {
                idgen.observe(item.id);
            }
            if state.account(rec.owner).is_none() {
                repairs.push((Ns::Coll, key));
                continue;
            }
            // Items naming deleted accounts are dropped from RAM; the record
            // loses them the next time the collection is written.
            rec.items
                .retain(|i| state.account_by_id(i.account_id).is_some());
            state.collections.insert(rec.id, rec);
        }

        for (ns, kind) in [(Ns::List, Kind::List), (Ns::Filt, Kind::Filter)] {
            for (key, bytes) in load(store, ns)? {
                let (slot, n) = match key.as_str().as_bytes() {
                    [b'l' | b'x', s, n] => (
                        parse_slot(*s).ok_or_else(|| corrupt(&key, "bad slot"))?,
                        unhex(*n).ok_or_else(|| corrupt(&key, "bad index"))?,
                    ),
                    _ => return Err(corrupt(&key, "unexpected key")),
                };
                if state.account(slot).is_none() {
                    repairs.push((ns, key));
                    continue;
                }
                if kind == Kind::List {
                    let rec: ListRec = codec::decode(kind, &bytes)?;
                    idgen.observe(rec.id);
                    state.lists.insert((slot, n), rec);
                } else {
                    let rec: FilterRec = codec::decode(kind, &bytes)?;
                    idgen.observe(rec.id);
                    for k in &rec.keywords {
                        idgen.observe(k.id);
                    }
                    for s in &rec.statuses {
                        idgen.observe(s.id);
                    }
                    state.filters.insert((slot, n), rec);
                }
            }
        }

        for (key, bytes) in load(store, Ns::Key)? {
            match key.as_str().as_bytes() {
                [b'k', h] => {
                    let slot = parse_slot(*h).ok_or_else(|| corrupt(&key, "bad slot"))?;
                    let rec: UserKeyRec = codec::decode(Kind::UserKey, &bytes)?;
                    if state.account(slot).map(|a| a.rec.id) == Some(rec.account_id) {
                        state.user_keys[slot as usize] = Some(rec);
                    } else {
                        repairs.push((Ns::Key, key));
                    }
                }
                [b'w', ..] => {
                    let sealed: crate::crypto::Sealed = codec::decode(Kind::TokenKey, &bytes)?;
                    let live = state
                        .tokens
                        .iter()
                        .any(|t| keys::token_seal(&t.rec.hash) == key);
                    if live {
                        state.token_seals.insert(key, sealed);
                    } else {
                        repairs.push((Ns::Key, key));
                    }
                }
                _ => return Err(corrupt(&key, "unexpected key")),
            }
        }

        for (key, bytes) in load(store, Ns::Inv)? {
            let rec: CodeRec = codec::decode(Kind::Code, &bytes)?;
            if keys::code(rec.id) != key {
                return Err(corrupt(&key, "id does not match key"));
            }
            idgen.observe(rec.id);
            let live = match rec.kind {
                CodeKind::Invite => true,
                CodeKind::Reset { slot, account_id } => {
                    state.account(slot).map(|a| a.rec.id) == Some(account_id)
                }
            };
            if live {
                state.invites.insert(rec.id, rec);
            } else {
                repairs.push((Ns::Inv, key));
            }
        }

        // Tombstoned accounts: everything that referenced them was skipped
        // above and queued for erasure; finally erase the account itself.
        for account in state.accounts.iter().flatten() {
            if account.rec.deleted {
                repairs.push((Ns::Acct, keys::account(account.slot)));
            }
        }

        // Votes are bits by slot: a tombstoned member's votes must not pass
        // to whoever reuses the slot.
        let mut rewrites: Vec<(u64, PollRec)> = Vec::new();
        for account in state.accounts.iter().flatten().filter(|a| a.rec.deleted) {
            for (id, poll) in &mut state.polls {
                if poll.voters() & bit(account.slot) != 0 {
                    for v in &mut poll.votes {
                        *v &= !bit(account.slot);
                    }
                    rewrites.push((*id, poll.clone()));
                }
            }
        }
        for (id, poll) in &rewrites {
            store.set(
                Ns::Stat,
                &keys::poll(*id),
                &codec::encode(Kind::Poll, poll)?,
            )?;
        }

        state.repairs += repairs.len() as u64 + rewrites.len() as u64;
        for (ns, key) in &repairs {
            store.erase(*ns, key)?;
        }
        for slot in 0..MAX_ACCOUNTS {
            if state.accounts[slot].as_ref().is_some_and(|a| a.rec.deleted) {
                state.accounts[slot] = None;
            }
        }

        let led_phrase = match store.get(Ns::Cfg, &keys::led_phrase())? {
            Some(bytes) => codec::decode::<String>(Kind::LedPhrase, &bytes)?,
            None => crate::board_status::DEFAULT_PHRASE.to_string(),
        };
        if !crate::board_status::valid_phrase(&led_phrase) {
            return Err(StoreError::Corrupt("invalid LED phrase".into()));
        }
        Ok((state, idgen, led_phrase, upgrade_schema))
    }
}
