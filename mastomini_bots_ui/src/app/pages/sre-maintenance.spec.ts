import { TestBed } from '@angular/core/testing';
import { Api } from '../api/api';
import { SreMaintenance } from './sre-maintenance';

describe('per-board restart permissions', () => {
  afterEach(() => TestBed.resetTestingModule());
  it('bulk enables explicitly, reports unconnected boards, and can disable all', async () => {
    const row = {board: 'https://one.local', enabled: false, credentials_set: true, paused: false};
    const get = vi.fn().mockResolvedValue({boards: [row]});
    const patch = vi.fn().mockResolvedValueOnce({boards: [{...row, enabled: true}]}).mockResolvedValueOnce({boards: [row]});
    TestBed.configureTestingModule({providers: [{provide: Api, useValue: {get, patch}}]});
    const fixture = TestBed.createComponent(SreMaintenance);
    fixture.componentRef.setInput('targets', 'https://one.local\nhttps://two.local');
    fixture.detectChanges(); await fixture.whenStable(); fixture.detectChanges();
    expect(patch).not.toHaveBeenCalled();
    const button = (text: string) => Array.from(fixture.nativeElement.querySelectorAll('button')).find(b => (b as HTMLButtonElement).textContent?.trim() === text) as HTMLButtonElement;
    button('Allow restarts on all boards').click(); await fixture.whenStable(); fixture.detectChanges();
    expect(patch).toHaveBeenCalledWith('/api/v1/bots/sre/actions/boards', {all: true});
    expect(fixture.nativeElement.textContent).toContain('Still monitor-only (connect maintenance first): https://two.local');
    button('Disable all restarts').click(); await fixture.whenStable(); fixture.detectChanges();
    expect(patch).toHaveBeenLastCalledWith('/api/v1/bots/sre/actions/boards', {all: false});
    expect(fixture.nativeElement.textContent).toContain('Restarts disabled for all boards.');
  });
});
