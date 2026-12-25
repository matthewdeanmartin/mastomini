import { Component, OnInit, inject, signal } from '@angular/core';
import { DatePipe } from '@angular/common';
import { FormsModule } from '@angular/forms';
import { ActivatedRoute, RouterLink } from '@angular/router';
import { Api, describe } from '../api/api';
import { Session } from '../api/session';
import { Bot } from '../api/models';
import { SettingFields, changedValues, initialValues } from './setting-fields';
import { SreHistory } from './sre-history';
import { SreActions } from './sre-actions';
import { beginConnection } from '../api/sre-connect';
import { SreMaintenance } from './sre-maintenance';

export interface Overview {
  incidents?: {reasons?: Record<string,string>, boards: Record<string,{maintenance:number,misses:number}>, recent: [number,string][]};
  boards: {
    host: string; url: string; status: string | null; boot_ms: number | null;
    resets: { at_ms: number; kind: string }[] | null;
    heap_kib: number | null; heap_usual_kib: number | null;
    largest_kib: number | null; largest_usual_kib: number | null;
    rssi: number | null; rssi_usual: number | null; readings: number;
  }[];
  findings: { host: string; rule: string; since_ms: number; action: string; todo: string }[];
  observations: string[];
  rules: { id: string; default: string; action: string; todo: string }[];
  notify: { channels: string[]; log: string[] };
  record: { bytes: number; limit: number; config_bytes?: number; config_limit?: number; history_bytes?: number; history_limit?: number; version?: number };
}

type Tab = 'fleet' | 'findings' | 'runbooks' | 'notify' | 'history' | 'setup';

/** `rule = action` lines for every rule that differs from its default. */
export function overrides(rules: Overview['rules'], chosen: Record<string, string>): string {
  return rules
    .filter((r) => (chosen[r.id] ?? r.action) !== r.default)
    .map((r) => `${r.id} = ${chosen[r.id] ?? r.action}`)
    .join('\n');
}

@Component({
  selector: 'app-sre',
  imports: [DatePipe, FormsModule, RouterLink, SettingFields, SreHistory, SreActions, SreMaintenance],
  template: `
    <h1>SRE</h1>
    <nav class="tabs" aria-label="SRE sections">
      @for (t of tabs; track t[0]) {
        <button type="button" class="btn btn--quiet" [class.on]="tab() === t[0]" (click)="tab.set(t[0])">{{ t[1] }}</button>
      }
    </nav>
    @if (error()) { <p class="error">{{ error() }}</p> }
    @if (o(); as o) {
      @if (o.record.version === 2) {
        <p class="small muted">Settings and credentials: {{ o.record.config_bytes }} / {{ o.record.config_limit }} bytes.
          History: {{ o.record.history_bytes }} / {{ o.record.history_limit }} bytes. Stored separately.</p>
      }
      @if (o.record.bytes > o.record.limit * 0.85 || (o.record.config_bytes ?? 0) > (o.record.config_limit ?? 1) * 0.85 || (o.record.history_bytes ?? 0) > (o.record.history_limit ?? 1) * 0.85) {
        <p class="error">SRE storage is nearing a section's limit. Oversized saves are refused; existing saved data is retained.</p>
      }
      @switch (tab()) {
        @case ('fleet') {
          @if (o.incidents; as feed) {
            <h2>Recent posting decisions</h2>
            @for (r of feed.recent; track r[0]) {
              <p class="small">{{ r[0] | date:'MMM d, HH:mm' }} · {{ r[1] }}</p>
            }
            <p class="muted small">Maintenance pauses incident posts. Direct notices and health checks continue.</p>
          }
          <p class="muted small">From the last digest; no board is called. “Usual” is the median of this board's last readings.</p>
          <div style="overflow-x:auto"><table>
            <thead><tr><th scope="col">Board</th><th scope="col">Status</th><th scope="col">Last reset</th>
              <th scope="col">Free RAM</th><th scope="col">Largest block</th><th scope="col">Wi-Fi</th></tr></thead>
            <tbody>
              @for (b of o.boards; track b.host) {
                <tr>
                  <th scope="row"><a [href]="b.url">{{ b.host }}</a>
                  @if (o.incidents; as feed) {
                    <div class="small">{{ feed.reasons?.[b.host] ?? ((feed.boards[b.host]?.misses ?? 0) + ' misses') }}</div>
                    @if (feed.boards[b.host]?.maintenance; as until) {
                      <button type="button" class="btn btn--quiet" (click)="maintenance(b.host,0)">End mute (until {{until | date:'HH:mm'}})</button>
                    } @else {
                      <button type="button" class="btn btn--quiet" (click)="maintenance(b.host,60)">Mute 1 hour</button>
                    }
                  }</th>
                  <td>{{ b.status ?? 'not seen yet' }}</td>
                  <td>
                    @if (b.resets?.length) { {{ b.resets![0].kind }}, {{ b.resets![0].at_ms | date:'MMM d, HH:mm' }}
                      @if (b.resets!.length > 1) { <span class="muted small">({{ b.resets!.length }} this week)</span> }
                    } @else if (b.boot_ms) { up since {{ b.boot_ms | date:'MMM d' }} } @else { — }
                  </td>
                  <td>{{ reading(b.heap_kib, b.heap_usual_kib, ' KiB', b.readings) }}</td>
                  <td>{{ reading(b.largest_kib, b.largest_usual_kib, ' KiB', b.readings) }}</td>
                  <td>{{ reading(b.rssi, b.rssi_usual, ' dBm', b.readings) }}</td>
                </tr>
              }
            </tbody>
          </table></div>
          <p><a [href]="'/'" (click)="$event.preventDefault(); check()">Check connections now</a>
            <span class="muted small"> (reads every board and sends a test notice)</span></p>
          @if (bot()?.last_check; as c) { <p class="small">{{ c.ok ? '✓' : '✗' }} {{ c.summary }}</p> }
        }
        @case ('findings') {
          @for (f of o.findings; track f.host + f.rule) {
            <p><strong>{{ f.host }}</strong> — {{ f.rule }} <span class="muted small">({{ f.action }}, since {{ f.since_ms | date:'MMM d, HH:mm' }})</span><br>
              {{ f.todo }} <a [href]="boardUrl(o, f.host) + '/.well-known/incidents'">Error log</a></p>
          } @empty { <p>No open findings. Resets are one-off events: see Fleet.</p> }
          @for (line of o.observations; track $index) { <p class="small">{{ line }}</p> }
        }
        @case ('runbooks') {
          <p class="muted small">What each kind of finding does: ignore (not posted), digest (a reply),
            notify (also sent to you), issue (a bug to file; also sent to you).</p>
          <form (ngSubmit)="saveRules(o)">
            <table>
              <thead><tr><th scope="col">Rule</th><th scope="col">Action</th><th scope="col">What to do</th></tr></thead>
              <tbody>
                @for (r of o.rules; track r.id) {
                  <tr>
                    <th scope="row"><code>{{ r.id }}</code></th>
                    <td><select [name]="'rule-' + r.id" [ngModel]="chosen()[r.id] ?? r.action" (ngModelChange)="choose(r.id, $event)">
                      @for (a of actions; track a) { <option [value]="a">{{ a }}{{ a === r.default ? ' (default)' : '' }}</option> }
                    </select></td>
                    <td class="small">{{ r.todo }}</td>
                  </tr>
                }
              </tbody>
            </table>
            <button class="btn" type="submit" [disabled]="busy()">Save rules</button>
            <button class="btn btn--quiet" type="button" (click)="resetRules(o)" [disabled]="busy()">Reset all to defaults</button>
          </form>
        }
        @case ('notify') {
          <p>Set up: {{ o.notify.channels.length ? o.notify.channels.join(', ') : 'none yet (see Setup)' }}.</p>
          <p><button class="btn" type="button" (click)="check()" [disabled]="busy() || !bot()?.ready">Send a test notice</button></p>
          @if (bot()?.last_check; as c) { <p class="small">{{ c.ok ? '✓' : '✗' }} {{ c.summary }}</p> }
          <h2>Last deliveries</h2>
          @for (line of o.notify.log.slice().reverse(); track $index) { <p class="small"><code>{{ line }}</code></p> }
          @empty { <p class="muted">Nothing sent yet.</p> }
        }
        @case ('history') { <app-sre-history /><app-sre-actions /> }
        @case ('setup') {
          @if (bot(); as b) {
            <p class="small">The posting account and on/off switch are on the <a routerLink="/bots">Bots</a> page.</p>
            <h2>Mastomini admin counts</h2>
            <p>Optional: include counts of open reports, pending approvals and expiring invites in the weekly digest.
              Board monitoring works without this connection. Sign in on Mastomini as an administrator to allow read-only access.</p>
            <p>{{ adminConnected(b) ? 'A read-only credential is saved.' : 'Not connected.' }}</p>
            <button type="button" class="btn" [disabled]="busy() || !b.instance" (click)="connectAdmin(b)">Connect to Mastomini</button>
            @if (!b.instance) { <p>Set the SRE bot's Mastodon server on the Bots page first.</p> }
            <p class="muted small">Save any edits below before connecting; connecting leaves this page.</p>
            <form (ngSubmit)="saveSettings(b)">
              <app-setting-fields [fields]="ordinaryFields(b)" prefix="sre" [(values)]="values" />
              <details>
                <summary>Legacy: single-board approval workflow</summary>
                <p>These older settings require approval for each restart. Use the per-board permissions below
                  to authorize automatic restarts instead. Existing legacy permissions are not converted automatically.</p>
                <app-setting-fields [fields]="maintenanceFields(b)" prefix="sre-maintenance" [(values)]="values" />
              </details>
              <details>
                <summary>Advanced: enter a read-only admin key manually</summary>
                <app-setting-fields [fields]="adminFields(b)" prefix="sre-admin" [(values)]="values" />
              </details>
              <button class="btn" type="submit" [disabled]="busy()">Save SRE settings</button>
            </form>
            <app-sre-maintenance [targets]="savedTargets(b)" />
          }
        }
      }
    } @else if (!error()) { <p class="muted">Loading…</p> }
  `,
})
export class SrePage implements OnInit {
  private readonly api = inject(Api);
  private readonly session = inject(Session);
  private readonly route = inject(ActivatedRoute);
  protected readonly tabs: [Tab, string][] = [
    ['fleet', 'Fleet'], ['findings', 'Findings'], ['runbooks', 'Runbooks'],
    ['notify', 'Notifications'], ['history', 'History'], ['setup', 'Setup'],
  ];
  protected readonly actions = ['ignore', 'digest', 'notify', 'issue'];
  protected readonly tab = signal<Tab>('fleet');
  protected readonly o = signal<Overview | null>(null);
  protected readonly bot = signal<Bot | null>(null);
  protected readonly chosen = signal<Record<string, string>>({});
  protected readonly values = signal<Record<string, string>>({});
  protected readonly busy = signal(false);
  protected readonly error = signal('');

  async ngOnInit(): Promise<void> {
    if (this.route.snapshot.queryParamMap.get('tab') === 'setup') this.tab.set('setup');
    await this.load();
  }

  protected ordinaryFields(b: Bot) { return b.settings.filter(f => f.key !== 'admin_key' && !f.key.startsWith('ops_')); }
  protected maintenanceFields(b: Bot) { return b.settings.filter(f => f.key.startsWith('ops_')); }
  protected adminFields(b: Bot) { return b.settings.filter(f => f.key === 'admin_key'); }
  protected adminConnected(b: Bot): boolean { return b.settings.some(f => f.key === 'admin_key' && f.set); }
  protected savedTargets(b: Bot): string { return b.settings.find(f => f.key === 'targets')?.value ?? ''; }
  protected async connectAdmin(b: Bot): Promise<void> {
    this.busy.set(true);
    this.error.set('');
    try {
      location.assign(await beginConnection(b.instance, this.api.token() ?? ''));
    } catch (e) {
      this.error.set(describe(e));
      this.busy.set(false);
    }
  }

  protected async maintenance(host:string,minutes:number): Promise<void> {
    try {
      await this.api.post('/api/v1/bots/sre/maintenance',{host,minutes});
      await this.load();
    } catch (e) {this.error.set(describe(e));}
  }

  private async load(): Promise<void> {
    try {
      const [overview, bots] = await Promise.all([
        this.api.get<Overview>('/api/v1/bots/sre/overview'),
        this.session.bots(),
      ]);
      this.o.set(overview);
      const sre = bots.find((b) => b.id === 'sre') ?? null;
      this.bot.set(sre);
      if (sre) this.values.set(initialValues(sre.settings));
      this.chosen.set({});
    } catch (e) {
      this.error.set(describe(e));
    }
  }

  protected reading(now: number | null, usual: number | null, unit: string, readings: number): string {
    if (now === null) return '—';
    if (usual === null) return `${now}${unit} (learning, ${readings} of 3)`;
    return `${now}${unit}, usually ${usual}${unit}`;
  }

  protected boardUrl(o: Overview, host: string): string {
    return o.boards.find((b) => b.host === host)?.url ?? `https://${host}`;
  }

  protected choose(id: string, action: string): void {
    this.chosen.update((c) => ({ ...c, [id]: action }));
  }

  private async saveSetting(settings: Record<string, string>): Promise<void> {
    this.busy.set(true);
    this.error.set('');
    try {
      await this.session.update('sre', { settings });
      await this.load();
    } catch (e) {
      this.error.set(describe(e));
    } finally {
      this.busy.set(false);
    }
  }

  protected saveRules(o: Overview): Promise<void> {
    return this.saveSetting({ runbook_rules: overrides(o.rules, this.chosen()) });
  }

  protected resetRules(o: Overview): Promise<void> {
    return this.saveSetting({ runbook_rules: overrides(o.rules.map((r) => ({ ...r, action: r.default })), {}) });
  }

  protected saveSettings(b: Bot): Promise<void> {
    return this.saveSetting(changedValues(b.settings, this.values()));
  }

  protected async check(): Promise<void> {
    this.busy.set(true);
    this.error.set('');
    try {
      await this.session.request('sre', 'check');
      // The check runs on the bot's worker; its result lands in a few seconds.
      for (let i = 0; i < 10; i++) {
        await new Promise((r) => setTimeout(r, 1500));
        const sre = (await this.session.bots()).find((b) => b.id === 'sre') ?? null;
        this.bot.set(sre);
        if (sre && !sre.running && !sre.queued) break;
      }
      this.o.set(await this.api.get<Overview>('/api/v1/bots/sre/overview'));
    } catch (e) {
      this.error.set(describe(e));
    } finally {
      this.busy.set(false);
    }
  }
}
