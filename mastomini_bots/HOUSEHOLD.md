# Household bots · B1–B5

Open **F10 → Bot Manager** in Fusuma, sign in and choose **Full desktop**. The board also serves the [web controls](https://mastomini-bots.local/app/). Saving settings does not require reflashing. Leave the current account, instance and seed in place.

## B1 · Find the noisy time of day

In **TownSquare → Full desktop**, choose the local SRE author on a post. Select **24 hours** or **7 days**. This uses the signed-in follower's normal access and makes GET requests only. The report never asks for a bot key. If you're not a follower, access is refused.

The bars count visible posts by UTC hour. A thread with one headline and three replies counts as four posts. The transition list recognizes the new incident format and some legacy down and recovery text. It cannot reconstruct every historical incident from a truncated or model-written headline. It ignores direct messages, boosts, filtered posts and other authors. Sensitive or content-warning text is excluded from classification. A window is marked partial if pagination stalls, a timestamp is invalid or the reader reaches 64 pages of 20 items. Deleted posts remain unavailable.

**Review JSON** shows what **Save reviewed JSON** writes locally. Only aggregate counts, UTC hour buckets, numbered boards, durations and recognized transitions leave the reader. These numbers are local to this report. You can share this file for analysis without sharing your login or the private feed.

In **Bot Manager → SRE → Incidents** review the six latest posting decisions, boot estimates, recent events, missed checks, retry outcomes and last recorded success. The board retains at most 16 events in its existing 4 KiB history budget. The failed stage is inferred from the transport error. A name lookup failure, slow reply or missing health response does not establish that a server rebooted. Compare simultaneous failures with HouseMetrics, a separate desktop check and planned cable swaps before diagnosing power or Wi-Fi.

## B2 · Separate probes from publishing

The default **Posting policy** groups failures first seen together. One scheduled slot contributes at most one observation to the counter, including an immediate retry. Three missed slots open a thread. Two consecutive first-attempt health responses from all affected boards produce a single reachability recovery reply. A valid response can still report a health warning. A missing endpoint, unknown status or retry-only answer interrupts both streaks. An interval longer than 1.5 times the configured cadence resets confirmation without closing an open thread. Each board shows its latest evidence and the reason for waiting or posting. Further outages on those boards are quiet for 30 minutes. The next report includes current pending and confirmed counts. Activity and per-board details stay available while the feed is quiet.

One digest runs at the first check at or after **Daily digest time** in the bot's configured zone, initially 07:30. The first check after an afternoon upgrade can therefore publish that day's digest. Optional weekly admin reporting is attached to it. Existing visibility, direct alerts, issue controls and restart approvals remain independent. The old posting behavior remains available under **Legacy**. The detailed reply settings apply to that mode. All SRE wording now comes from Rust. Legacy model settings are ignored.

Choose **Mute 1 hour** before unplugging a board. **End maintenance** cancels early. Monitoring continues and incident counting resumes after expiry. This only affects the Mastodon incident feed. The authenticated maintenance API accepts 0, 30, 60 or 120 minutes.

## B3 · Civilization in a Shoebox

One vote can decide a turn at expiry. Empty polls expire normally and the next check opens the same question as a reply, with the same choices, day and memory, without a model request. Each renewal uses the old post ID as its retry key. A previously deployed 23-hour poll keeps its original deadline. The first replacement uses the new duration, at most seven days or the instance maximum.

Disable **Reopen empty polls** to wait indefinitely instead. **Reopen this choice** requires a paused ballot and publishes a replacement. Missing totals are an error. Positive ties retain their chosen winner through generation retries.

Optional early closure applies to new ballots. Choose two votes or solo mode. After 12 hours the next check may close the poll and fetch the final tally. Use an interval schedule if daily checks are too slow. A server without the advertised author-close route waits until expiry. The Mastomini P4 stores the final deadline and existing votes together, rejects later votes and requires the author's write scope.

## B4 · See the bubbles

In **Fishtank → Preview** or **Compare tanks** on the website, compare the same upcoming day at four, six and eight residents. Set **Residents** to four for more open water. Eight is the compatibility default. Four and six retain species behavior with extra space around neighbors, protect fresh trails and avoid eating the last small animal. The original four rows of water plus air fit in the existing post format. The browser is useful for systems with incomplete emoji fonts.

Each population change takes effect on the next unpublished day. Earlier days use the previous rules. The S3 keeps up to 32 changes for each current seed and start date. Preview is bounded to day 2,500. Changing the seed or start date starts a different tank.

Across 30 seeds and 90 days at four residents, 8,855 of 9,118 tracked departures left a fresh bubble at the starting water square. Median clear water was 19 of 32 cells. These are simulation results. Actual legibility also depends on the display font.

## B5 · Compare models on Windows

Run from `mastomini_bots` in Git Bash, using a new output directory for each comparison.

```bash
python -X utf8 scripts/test_bot_bench.py
python -X utf8 scripts/bot_bench.py --out ../.local/benchmark-01
```

The [live comparison and deployment choices](MODEL_REPORT.md) cover all five model-using bots. Each has a **Use tested models** toggle. A board-local spending meter appears under **Device → OpenRouter**. SRE is independent and requires no key.

The default is offline. Forty synthetic prompts exercise factual SRE classification, game rules, character continuity and constrained replies. Each runs three times with one retry allowed. Twelve deliberately bad first answers check the scoring. A deterministic SRE template supplies 30 comparisons. The canned run should log 162 attempts at zero cost. Never use these numbers to rank live models.

The optional paid runner reads `OPENROUTER_API_KEY` from the environment. It needs `--live`, one or more `--candidate model-id@provider` arguments, a USD `--budget` and a verified maximum USD `--reserve` for one request. It declines a request without room for the reserve and stops on an unknown cost or reserve overrun. A reserve is a client estimate. Use a provider-side spending limit for a hard ceiling. No key or household content belongs in a fixture. Choose the precise Qwen 35B variant and provider from the coding trial, the configured model, the source default `google/gemma-4-31b-it` and a smaller candidate.

Inspect `summary.json` for sample sizes, first-pass quality, retries, latency, tokens and dollars per accepted answer including failures. Review `blind.json` for voice and fun before consulting `answer_key.json`, whose entries point to zero-based rows in `attempts.jsonl`. Require complete samples and inspect every factual or game failure. No model selection or change to live settings is automatic.
