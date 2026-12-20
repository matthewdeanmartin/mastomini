import { Component, OnInit, inject, input, signal } from '@angular/core';
import { FormsModule } from '@angular/forms';
import { Api, describe } from '../api/api';
interface Permission { board: string; enabled: boolean; credentials_set: boolean; paused: boolean; last_attempt_ms: number | null; }
@Component({
  selector: 'app-sre-maintenance', imports: [FormsModule],
  template: `<h2>Restart permissions</h2>
    <p>Allow restarts separately for each board. Saving permission authorizes SRE to act without asking again.
      Unconfigured boards stay monitor-and-notify only. The SRE bot must be on.</p>
    <p class="small">Currently SRE acts on fresh collector measurements predicting falling heap, after checking that
      the board supports a planned restart. It does not reboot every board with a warning or one it cannot reach.
      At most one attempt per board per day; restarts are spaced apart. Shared outages suppress restarts.</p>
    <p><button type="button" class="btn" [disabled]="busy()" (click)="all(true)">Allow restarts on all boards</button>
      <button type="button" class="btn btn--quiet" [disabled]="busy()" (click)="all(false)">Disable all restarts</button></p>
    @if (notice()) { <p role="status">{{ notice() }}</p> }
    @if (error()) { <p class="error">{{ error() }}</p> }
    @for (board of boards(); track board) {
      <section class="panel"><strong>{{ board }}</strong>
        <p>{{ row(board)?.enabled ? 'Restarts allowed by your configuration' : 'Monitor and notify only' }}
          {{ row(board)?.paused ? ' — paused: last restart outcome is unknown' : '' }}</p>
        <p class="small">{{ row(board)?.credentials_set ? 'Maintenance credentials saved.' : 'Maintenance connection not configured.' }}</p>
        <button type="button" class="btn" [disabled]="busy() || (!row(board)?.enabled && !row(board)?.credentials_set)"
          (click)="save(board, {enabled: !row(board)?.enabled})">{{ row(board)?.enabled ? 'Disable restarts' : 'Allow automatic restarts' }}</button>
        @if (row(board)?.paused) {
          <button type="button" class="btn btn--quiet" [disabled]="busy()" (click)="save(board, {resume: true})">I checked this board — resume</button>
        }
        <details><summary>Maintenance connection</summary>
          <p class="small">For existing firmware, these two credentials come from this board's deployment configuration.
            Computer-managed setup will fill them in; discovery and pairing are not implemented yet.</p>
          <label>Maintenance credential<input type="password" autocomplete="off" [ngModel]="keys[board]?.safe ?? ''" (ngModelChange)="key(board, 'safe', $event)" /></label>
          <label>Restart credential<input type="password" autocomplete="off" [ngModel]="keys[board]?.approval ?? ''" (ngModelChange)="key(board, 'approval', $event)" /></label>
          <button type="button" class="btn" [disabled]="busy() || !keys[board]?.safe || !keys[board]?.approval"
            (click)="connect(board)">Save maintenance connection</button>
        </details>
      </section>
    } @empty { <p>Add HTTPS board addresses under Boards, then save SRE settings.</p> }
    <p class="muted small">An unknown restart outcome pauses that board until you check it. Other configured boards remain eligible.</p>`,
})
export class SreMaintenance implements OnInit {
  readonly targets = input('');
  private readonly api = inject(Api);
  protected readonly permissions = signal<Permission[]>([]);
  protected readonly error = signal('');
  protected readonly busy = signal(false);
  protected readonly notice = signal('');
  protected keys: Record<string, {safe: string; approval: string}> = {};
  protected boards(): string[] {
    return [...new Set([...this.targets().split('\n').map(s => s.split('#')[0].trim().replace(/\/$/, '')).filter(s => s.startsWith('https://')),
      ...this.permissions().map(p => p.board)])];
  }
  protected row(board: string) { return this.permissions().find(p => p.board === board); }
  protected key(board: string, name: 'safe' | 'approval', value: string) {
    this.keys[board] ??= {safe: '', approval: ''}; this.keys[board][name] = value;
  }
  async ngOnInit(): Promise<void> {
    try { this.permissions.set((await this.api.get<{boards: Permission[]}>('/api/v1/bots/sre/actions/boards')).boards); }
    catch (e) { this.error.set(describe(e)); }
  }
  protected async connect(board: string): Promise<void> {
    await this.save(board, {safe_key: this.keys[board].safe, approval_key: this.keys[board].approval});
    delete this.keys[board];
  }
  protected async save(board: string, changes: Record<string, unknown>): Promise<void> {
    this.busy.set(true); this.error.set('');
    try { this.permissions.set((await this.api.patch<{boards: Permission[]}>('/api/v1/bots/sre/actions/boards', {board, ...changes})).boards); }
    catch (e) { this.error.set(describe(e)); }
    finally { this.busy.set(false); }
  }
  protected async all(enabled: boolean): Promise<void> {
    this.busy.set(true); this.error.set(''); this.notice.set('');
    try {
      this.permissions.set((await this.api.patch<{boards: Permission[]}>('/api/v1/bots/sre/actions/boards', {all: enabled})).boards);
      const missing = this.boards().filter(b => !this.row(b)?.enabled);
      const paused = this.permissions().filter(p => p.enabled && p.paused).length;
      this.notice.set(!enabled ? 'Restarts disabled for all boards.' :
        `${this.permissions().filter(p => p.enabled).length} boards authorized.${missing.length ? ' Still monitor-only (connect maintenance first): ' + missing.join(', ') + '.' : ''}${paused ? ' ' + paused + ' remain paused after an unknown outcome.' : ''}`);
    } catch (e) { this.error.set(describe(e)); }
    finally { this.busy.set(false); }
  }
}
