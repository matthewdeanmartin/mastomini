import { Component, OnInit, inject, signal } from '@angular/core';
import { RouterLink } from '@angular/router';
import { Api, describe } from '../api/api';
import { Session } from '../api/session';
import { finishConnection } from '../api/sre-connect';

@Component({
  selector: 'app-sre-connect', imports: [RouterLink],
  template: `<h1>Connect Mastomini admin counts</h1><p [class.error]="failed()">{{ message() }}</p>
    <a routerLink="/sre" [queryParams]="{tab: 'setup'}">Back to SRE Setup</a>`,
})
export class SreConnectPage implements OnInit {
  private readonly session = inject(Session);
  private readonly api = inject(Api);
  protected readonly message = signal('Finishing the connection…');
  protected readonly failed = signal(false);
  async ngOnInit(): Promise<void> {
    const params = new URLSearchParams(location.search);
    history.replaceState(null, '', `${location.pathname}#/sre-connect`);
    try {
      if (!this.session.signedIn()) throw new Error('Sign in to the bots board, then start the connection again from SRE Setup.');
      const bot = (await this.session.bots()).find(b => b.id === 'sre');
      if (!bot) throw new Error('The SRE bot is unavailable.');
      const token = await finishConnection(params, bot.instance, this.api.token() ?? '');
      await this.session.update('sre', { settings: { admin_key: token } });
      this.message.set('Mastomini admin counts connected. Weekly admin digest and board maintenance settings have not changed.');
    } catch (e) {
      this.failed.set(true);
      this.message.set(describe(e));
    }
  }
}
