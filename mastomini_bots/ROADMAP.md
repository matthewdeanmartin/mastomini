# Household bot roadmap

B1–B5 implemented December 20, 2026. See the [operator guide](HOUSEHOLD.md) for behavior, validation and limits. B6 remains a proposal. Live feed history and a paid model comparison remain unmeasured. Run each change against desktop fixtures first, then preview it on the S3 with publishing disabled. A scheduled run may record a useful result even when it sends nothing. Keep the current bot accounts, visibility choices and game state.

## B1 · Explain the SRE feed

Under the former default policy, a quick failure and recovery could produce two headlines plus individual replies. [SRE](src/bots/sre.rs) defaults to a five-minute interval, retries a failed probe immediately and, in legacy mode, compares board status with the last published digest. The legacy hourly limit covers *unchanged* unhealthy digests. Status changes, observations and a due admin digest can bypass that limit. [Confirmation](src/bots/sre_confirm.rs) already filters some transient warnings. Check the actual deployed settings before estimating the scale. The household account is followers-only. This diagnosis comes from the source, with no live post count or attribution of outages yet.

1. In TownSquare, let an authorized follower select the SRE profile and preview a **local activity report** for the last 24 hours or seven days. Reuse normal account visibility checks. Read that author's statuses, including its thread replies, and paginate until the requested boundary. Mark incomplete windows. Treat missing access differently from zero posts.
2. Save only a user-reviewed summary for analysis. Include time buckets, anonymous board labels, headline and reply counts, reason codes, incident length and repeated transitions. Exclude other authors, DMs, post bodies, credentials and raw diagnostic text. No posting scope, bot admin key or remote model needed.
3. In Bot Manager show why each run posted or stayed quiet. Retain a bounded history of scheduled slot, failed stage (name lookup, connection, TLS, timeout, HTTP or application health), retry result, elapsed time, last success and boot/uptime evidence when available. Correlate simultaneous losses with the observer's connectivity, a second desktop check, HouseMetrics and planned unplug/reflash windows. Label uncertain events “unreachable from SRE”. Never infer a reboot from a missed request alone.

**Done when** a fixture with 3 headlines and 6 replies reports 9 posts and the correct incident count. An unauthorized account receives no private activity. Compare one ordinary day with a maintenance day before tuning defaults.

## B2 · One incident per outage

- Keep sampling. Use three failed scheduled checks to open and two consecutive successful checks to close. A same-slot retry cannot satisfy another check. Display a pending failure immediately in Bot Manager. Preserve urgent, independently confirmed fault alerts.
- Publish one followers-only scheduled digest at the chosen daily time, including quiet days if required. Put per-board detail in Bot Manager. Group concurrent failures into a single incident. Post at most one opening and one recovery per incident, with recovery in the same thread. Never announce recovery for a failure nobody saw.
- Merge a relapse within 30 minutes into the same incident. Roll further chatter into the digest. Add per-board maintenance with automatic expiry. Keep status history during maintenance and reassess at expiry. Leave restart approvals, issue filing and direct notification policy independent.
- Persist only bounded transition state and idempotency keys. Test a reboot, a failed post and an uncertain delivery before enabling publication.

**Replay gate** at the proposed five-minute interval

| Observations | Expected feed beyond the scheduled digest |
| --- | --- |
| 24 hours alternating failures and successes | None |
| Three misses, eight more misses, two successes | One opening and one recovery |
| Eight boards fail together during a network interruption | One grouped thread |
| Routine USB maintenance ending healthy | None |
| Warning while the health URL still answers | No outage headline |

## B3 · Civilization in a Shoebox waits for players

The original [Shoebox](src/bots/shoebox.rs) waited for a 23-hour poll to expire, then broke ties randomly. At zero votes every option tied. [Mastomini advertises seven days](../mastomini_rs/src/api/instance.rs) and its [poll routes](../mastomini_rs/src/api/statuses.rs) originally supported reading and voting. B3 added author-only closure. A bot deciding early would leave a live ballot whose later votes did nothing.

- Use a seven-day single-choice poll, bounded by the instance's advertised maximum. With zero votes, freeze the story and spend zero model tokens. At Matt’s request the next check automatically republishes the same choice after expiry, referencing the expired poll. Turn off **Reopen empty polls** for manual reopening. Preserve the game, turn and options. Use the old post ID in the retry key.
- At expiry one vote is enough. Count all votes. Break positive ties once and save the result before generation. Treat missing totals as unknown. Show the deadline and rule on every ballot.
- For faster play on Mastomini add an author-only atomic close operation with a capability link. Offer an optional two-vote quorum after a 12-hour grace period, or one vote in explicit solo mode. Show the rule in advance. Close and re-read the final tally before advancing. Keep waiting on hosts without this capability. Check for votes cheaply without generating text each time.

**Done when** two silent weeks produce two renewals of the same question, no extra turns and no further model calls. Test a late deciding vote racing closure, a tie, missing totals, an expired empty ballot, a reboot and a post retry. Each accepted ballot advances once at most.

## B4 · Give the aquarium some open water

The current [tank](src/bots/fishtank.rs) starts eight creatures in an 8 by 5 grid with one row of air. Bubbles also affect movement. Preserve deterministic replay from seed, start date and slot, wall behavior, species behavior and trail aging.

- Preview the current eight alongside six and four residents at the same dates. Try four first, including a small fish and a predator. Prefer moves that leave visible water between unrelated fish and avoid overwriting fresh trails when another legal move exists.
- Keep existing tanks on their current rules until an explicit change. Version the rules and record the transition day. Preview the first new frame and keep the previous seed and roster available. Avoid silently rewriting earlier days or duplicating a post.
- Score 30 seeds over 90 simulated days. Target at least 75% of moving creatures leaving an identifiable fresh bubble and at least half the water cells clear on the median frame. Check the 140-character limit, exact replay after reboot, no missing residents, and phone-width rendering. Review actual frames alongside the numbers.

## B5 · Choose OpenRouter models by task

Treat Qwen 35B as the candidate to beat. Record the exact OpenRouter model ID and provider used in the coding comparison before running. Compare with the [source default](src/openrouter.rs) `google/gemma-4-31b-it`, the configured model per bot and one smaller candidate. Include a deterministic SRE template as a zero-cost reference.

- Build a Windows replay harness using synthetic cases only. Start with ten each for factual SRE summaries, valid Shoebox transitions, character continuity and short replies. Include contradictions, stale observations, hostile quoted instructions and strict length limits.
- Pin prompt revision, context, temperature, token limit and retries. Validate offline with canned responses. A paid run requires an explicit cost ceiling and stops at the ceiling. Keep account data, private posts and household secrets out of prompts.
- Repeat each case three times. Record first-pass validity, wrong facts, rule violations, retry rate, median and p95 latency, tokens and cost per **accepted** result including failures. Blind-review a shuffled set for voice and fun. Require zero invented outages and no illegal game transitions in the sample. Reject malformed responses before posting.
- Publish a per-task comparison with sample sizes, run date and failures. Choose the cheapest passing model within the latency budget for each job. Keep factual decisions and vote counting in Rust. A model can phrase the result.

## B6 · Small experiments for a small audience

| Bot | First interaction | When it stays quiet |
| --- | --- | --- |
| Last Seen | Ask which board was last reachable and see the time, probe location and confidence. | Always until asked by an authorized operator. |
| Matinée | Pick a movie from Chonkster's explicitly public shelf and vote on a watch time. | No public titles or a poll already open. Never show restricted names. |
| The House Detective | Guess which room produced an anonymized HouseMetrics sparkline. Reveal the answer after a guess. | No guess, no new puzzle. |
| The Night Porter | Ask what changed while you slept and get one private summary from the incident log. | No request, no post. |
| Tiny Museum | Nominate one public household artifact, then add a caption by reply. | No nominations, no exhibit. |
| Postcard from Mars | Ask the rover for a postcard from a discovered landmark using its saved history. | No requests or discoveries. |
| Two-Key Lighthouse | Two different neighbors light the beacon by replying to the same thread. | One keeper can wait indefinitely. |
| Pocket Naturalist | Ask about a fish and see its last three moves in a small annotated grid. | Answers on demand using local replay. |
| One Good Line | Each participant adds a line to a six-line story. The bot prints the finished poem. | Wait for human contributions. |
| The Repair Café | Volunteers claim a household issue and leave one note about the fix. | No action until someone claims or resolves an issue. |

Prototype **Pocket Naturalist** first. It tests whether a reader can follow one animal across days, uses existing deterministic data and needs no paid model. Start with a private preview and require deliberate enablement for any new publishing account.
