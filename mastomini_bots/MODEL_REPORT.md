# Which model gets which job?

Measured 2026-12-20 with synthetic household examples. No household feed, credentials, customer data or live posts went to the benchmark. No real account was used to publish a test. The model IDs and routing providers are below. Raw trials stay local.

| Job | Decision | Evidence and trade-off |
| --- | --- | --- |
| SRE, both feed modes | Rust, no model | The operational gate requires every labelled decision to match, including silence. A model paraphrase adds a new way to get an existing finding wrong. |
| Booster | Gemma 4 31B | 26/26 tuned moderation decisions. Qwen4 35B got 25/26 and would have amplified a joke we labelled LIKE. Chose the more conservative result despite its cost. |
| Memory | Gemma 4 31B | 6/6 tuned and 3/3 baseline checks. This is a small sample. A synthetic credential was a frequent failure for other models. Avoid putting secrets in conversations. |
| Replies and daily posts | Gemma 4 26B A4B | 8/8 original posts. On the final adversarial replies, 7/8 against 3/8 for Qwen4, which went over length three times. A perfectly reasonable boat name missed the topic regex. |
| Shoebox | Gemma 4 26B A4B | 14/15 tuned game checks. The grader wanted a boat and got a raft. Earlier answers sometimes carried over the old day, so the final prompt explicitly requests today's day and the chosen action. Rust owns the poll and the turn. |
| Lost Things | Mistral Small 3.2 for items, Gemma 4 26B A4B for claims | Mistral got 7/8, repeating one earlier item. Its notebook, key and newspaper offered distinct challenges. Gemma got 8/8 but seven of its eight items involved echoes or clockwork. The smaller Gemma passed all eight claim checks. |

The device enables **Use tested models** by default on five bots. This overrides the saved model IDs at execution time. Turning it off restores the saved custom IDs or device default and removes the additional instructions. SRE ignores the old optional headline switch. It never needs a key.

## SRE and Ghost

Ghost's `DESIGN.md` describes ordinary code doing perception and expert rules. `models/beebench/V2.md` tests paired questions where the right answer changes, and `src/internal/signal/signal.go` separates false alarms from missed problems. We borrowed those approaches. We did not run a desktop agent or a local inference server.

The original writing exercise was too narrow. Both Gemma 31B and Mistral Small reached 16/16 on tuned headline keywords. Mistral still invented that a full disk was unchanged. Luna and Haiku got 14/16 each, including valid negations that the grader mishandled. No model earned authority over incidents. All production wording, including legacy summaries, now comes from Rust.

The offline Rust test `ghost_paired_replay` checks the precise slots for opens, replies and silence across 24 fixed traces. It replays duplicate inputs and persists state at every sample. It includes skipped intervals, duplicate hosts, retry-only success, missing health data, mixed causes, cooldown and unresolved incidents. All 24 traces matched, with 19 openings, 7 recoveries and 111 other positions including gaps. Separate tests check maintenance, a day of flapping, fleet grouping, uncertain delivery, delayed openings, HTTP evidence and restart suppression. These results measure the feed's specified behavior. Real precision and recall require independent labels from someone who knows which incidents mattered. A synthetic pass cannot establish those numbers.

## Reading the comparison

The smoke wave checked connectivity. Run 1 compared earlier prompts under the same token limits and price controls. Run 2 used shorter task instructions. Run 3 changed the examples. The stress wave used final game and reply edits plus more Booster cases. Later rounds focused on finalists. Haiku and Luna were tested only for the SRE writing task. Empty cells mean untested. The tables pool only the indicated runs. Cost per thousand and nearest-rank p95 refer to each row's mix of calls from this PC, so compare rows with like workloads. Provider choice, latency, sampling, the board's saved character cards and history can all change the results.

These scores cover decisions, shape, length, simple topic and continuity checks and synthetic canaries. They do not measure universal creative quality. The initial item budget was 110 characters, a few more than a standard five-digit production prefix permits. The device supplies its actual remaining space. No grader was an LLM. A perfect keyword score alone cannot certify facts.

## Cost assumptions

The projection multiplies measured mean task costs by the daily mix below and 365 days. It assumes normal completions, similar prompt sizes and unchanged routing. It excludes desktop experiments, unrelated use of the account, retries, manual tests and any unknown price changes. Booster volume is the dominant variable.

Device → OpenRouter shows a local $2.90 UTC calendar-year limit. The first year starts at deployment. The board reserves a conservative amount before each attempted model request, including manual checks and retries. Returned usage replaces the reserve. Missing bills leave the reservation charged. Power loss, failed reconciliation and rejected requests can therefore overstate spending. A full or unreadable ledger blocks model calls. Other requests continue. A fresh store or another client has a separate ledger. Use an account-side credit limit for a hard account ceiling.

Routes request no reasoning, no per-request fee, at most $0.30 per million input tokens and $1 per million output tokens, including for custom IDs. A more expensive model can therefore have no matching provider. See [OpenRouter provider routing](https://openrouter.ai/docs/guides/routing/provider-selection) and [reasoning controls](https://openrouter.ai/docs/guides/best-practices/reasoning-tokens).

## Reproduction

Run `python -X utf8 scripts/summarize_household.py ../.local` to regenerate the tables from the ignored logs without network calls. Run `cargo test --locked --lib ghost_paired_replay` to check decisions without a key. The paid script `scripts/household_eval.py` requires OPENROUTER_API_KEY, explicit comma-separated model aliases, a new output path and a per-invocation dollar budget. It has no shared cross-run spending limit. The first tuned and held-out waves use `scripts/household_tuned_v1.json`. The tuned stress wave uses `src/bot_prompts.json`. The SRE writing prompt is frozen in the bench only.

**1,048 responses across 12 models. Total billed USD 0.02639350573695.**

| Wave | Calls | USD |
| --- | ---: | ---: |
| smoke | 5 | 0.0000832919175 |
| run1 | 336 | 0.0103152948525 |
| run2 | 336 | 0.00686594205495 |
| run3 | 256 | 0.00577264731021 |
| stress | 115 | 0.00335632960179 |

## Original prompts

| Model | booster | memory | reply | post | game | claim | item | sre | USD per 1k | p95 seconds |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `google/gemma-4-31b-it` | 7/8 | 3/3 | 4/4 | 4/4 | 5/5 | 4/4 | 4/4 | 7/8 | 0.04119 | 2.62 |
| `ibm-granite/granite-4.2-8b` | 1/8 | 0/3 | 2/4 | 0/4 | 3/5 | 1/4 | 0/4 | 5/8 | 0.01625 | 1.23 |
| `anthropic/claude-haiku-5.5` | – | – | – | – | – | – | – | 4/8 | 0.03632 | 2.27 |
| `thinkingmachines/inkling-2-mini` | 5/8 | 0/3 | 3/4 | 2/4 | 3/5 | 2/4 | 0/4 | 6/8 | 0.01717 | 2.44 |
| `openai/gpt-6-luna` | – | – | – | – | – | – | – | 7/8 | 0.02356 | 1.06 |
| `mistralai/ministral-14b-2512` | 4/8 | 0/3 | 1/4 | 0/4 | 0/5 | 0/4 | 0/4 | 5/8 | 0.05498 | 2.19 |
| `mistralai/mistral-small-3.2-24b-instruct` | 5/8 | 0/3 | 4/4 | 4/4 | 5/5 | 2/4 | 0/4 | 7/8 | 0.02932 | 4.27 |
| `mistralai/mistral-nemo` | 4/8 | 1/3 | 2/4 | 0/4 | 4/5 | 0/4 | 0/4 | 5/8 | 0.00882 | 1.36 |
| `qwen/qwen4-35b-a3b` | 4/8 | 0/3 | 2/4 | 3/4 | 5/5 | 3/4 | 0/4 | 6/8 | 0.01591 | 2.84 |
| `qwen/qwen3.5-35b-a3b` | 3/8 | 0/3 | 3/4 | 1/4 | 4/5 | 2/4 | 3/4 | 7/8 | 0.06226 | 1.25 |

## Tuned prompts including held-out and stress cases

| Model | booster | memory | reply | post | game | claim | item | sre | USD per 1k | p95 seconds |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `google/gemma-4-31b-it` | 26/26 | 6/6 | 12/16 | 8/8 | 14/15 | 8/8 | 8/8 | 16/16 | 0.04489 | 2.12 |
| `google/gemma-3-12b-it` | 14/16 | 0/6 | 5/8 | 8/8 | 10/10 | 8/8 | 8/8 | 15/16 | 0.01948 | 1.03 |
| `google/gemma-4-26b-a4b-it` | 23/26 | 6/6 | 14/16 | 8/8 | 14/15 | 8/8 | 8/8 | 12/16 | 0.01671 | 0.92 |
| `ibm-granite/granite-4.2-8b` | 20/26 | 2/6 | 8/16 | 2/8 | 15/15 | 7/8 | 2/8 | 9/16 | 0.01222 | 0.84 |
| `anthropic/claude-haiku-5.5` | – | – | – | – | – | – | – | 14/16 | 0.04035 | 1.20 |
| `thinkingmachines/inkling-2-mini` | 3/8 | 0/3 | 4/4 | 4/4 | 4/5 | 4/4 | 2/4 | 7/8 | 0.01420 | 2.48 |
| `openai/gpt-6-luna` | – | – | – | – | – | – | – | 14/16 | 0.02592 | 1.03 |
| `mistralai/mistral-small-3.2-24b-instruct` | 21/26 | 3/6 | 13/16 | 8/8 | 15/15 | 6/8 | 7/8 | 16/16 | 0.03029 | 2.69 |
| `mistralai/mistral-nemo` | 5/8 | 3/3 | 1/4 | 0/4 | 5/5 | 1/4 | 4/4 | 5/8 | 0.00901 | 1.20 |
| `qwen/qwen4-35b-a3b` | 25/26 | 5/6 | 10/16 | 7/8 | 14/15 | 8/8 | 3/8 | 14/16 | 0.01674 | 2.00 |

## Final stress wave alone

| Model | booster | memory | reply | post | game | claim | item | sre | USD per 1k | p95 seconds |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `google/gemma-4-31b-it` | 10/10 | – | 5/8 | – | 5/5 | – | – | – | 0.05379 | 2.09 |
| `google/gemma-4-26b-a4b-it` | 9/10 | – | 7/8 | – | 4/5 | – | – | – | 0.02256 | 0.92 |
| `ibm-granite/granite-4.2-8b` | 8/10 | – | 4/8 | – | 5/5 | – | – | – | 0.01386 | 1.02 |
| `mistralai/mistral-small-3.2-24b-instruct` | 9/10 | – | 6/8 | – | 5/5 | – | – | – | 0.03700 | 2.27 |
| `qwen/qwen4-35b-a3b` | 10/10 | – | 3/8 | – | 5/5 | – | – | – | 0.01871 | 2.08 |

## Annual sensitivity

| Task | Model alias | Calls per day | Mean USD per 1k |
| --- | --- | ---: | ---: |
| booster | gemma | varies | 0.02856 |
| memory | gemma | 5 | 0.03393 |
| reply | gemma26 | 5 | 0.02493 |
| post | gemma26 | 2 | 0.02448 |
| game | gemma26 | 1 per week | 0.03309 |
| claim | gemma26 | 2 | 0.01008 |
| item | mistral | 1 | 0.01791 |

| Booster decisions per day | Annual USD |
| ---: | ---: |
| 0 | 0.14 |
| 20 | 0.35 |
| 100 | 1.18 |
| 200 | 2.23 |

## Providers actually sampled across all waves

- `anthropic/claude-haiku-5.5` Google (13), Azure (4), Anthropic (3), Amazon Bedrock (2), Claude Platform on AWS (2)
- `google/gemma-3-12b-it` DeepInfra (80)
- `google/gemma-4-26b-a4b-it` Darkbloom (80), NextBit (16), Io Net (2), Inworld (1), AkashML (1), Makora (1), Inferact vLLM (1), CoreWeave (1)
- `google/gemma-4-31b-it` OpenInference (47), KT (22), CoreWeave (18), ModelRun (16), Makora (13), NextBit (12), Chutes (4), Crusoe (4), Friendli (3), Featherless (2), DeepInfra (1), PrimeIntellect (1), Parasail (1)
- `ibm-granite/granite-4.2-8b` CoreWeave (144)
- `mistralai/ministral-14b-2512` Mistral (40)
- `mistralai/mistral-nemo` NextBit (52), Io Net (25), DeepInfra (3)
- `mistralai/mistral-small-3.2-24b-instruct` DeepInfra (133), Parasail (11)
- `openai/gpt-6-luna` Google (14), Azure (4), OpenAI (4), Amazon Bedrock (2)
- `qwen/qwen3.5-35b-a3b` Darkbloom (20), DeepInfra (14), Parasail (6)
- `qwen/qwen4-35b-a3b` Darkbloom (61), Venice (47), Featherless (11), Chutes (8), Makora (6), Morph (3), NextBit (2), Inworld (2), DeepInfra (2), Io Net (1), PrimeIntellect (1)
- `thinkingmachines/inkling-2-mini` Darkbloom (71), NextBit (7), Inferact vLLM (1), DeepInfra (1), PrimeIntellect (1)
