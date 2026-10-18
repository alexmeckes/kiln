import { CloudProgressClient } from './progress-cloud.js';

export class ProgressCloudPanel {
  constructor(root, parent) {
    this.root = root;
    this.parent = parent;
    this.client = null;
    this.observed = null;
    this.working = false;
    root.innerHTML = `<details><summary>Cloud progress</summary>
      <p>Compare local and remote progress, then choose which copy to keep. Sync never loads a game or merges progress automatically.</p>
      <label>Service URL <input data-cloud="endpoint" type="url" autocomplete="off"></label>
      <label>Access token <input data-cloud="token" type="password" autocomplete="off"></label>
      <div class="progress-actions"><button data-cloud="connect">Connect</button><button data-cloud="inspect">Compare copies</button>
      <button data-cloud="push">Use local copy in cloud</button><button data-cloud="pull">Use cloud copy locally</button><button data-cloud="retry">Retry pending upload</button></div>
      <pre data-cloud="preview" hidden></pre><p data-cloud="status" role="status" aria-live="polite"></p></details>`;
    this.control('endpoint').value = new URL('/cloud-progress', location.href).href;
    for (const action of ['connect', 'inspect', 'push', 'pull', 'retry'])
      this.control(action).addEventListener('click', () => this.perform(action));
    this.update();
  }
  control(name) {
    return this.root.querySelector(`[data-cloud="${name}"]`);
  }
  matches(context) {
    const o = this.observed;
    return (
      context &&
      o &&
      o.owner === context.owner &&
      o.slot === context.slot &&
      o.slots.prefix === context.slots.prefix &&
      this.client?.gameId === context.contract.game_id
    );
  }
  update() {
    const context = this.parent.context();
    const busy = this.working || this.parent.working || this.parent.runtimeBusy();
    const connected = this.client && context && this.client.gameId === context.contract.game_id;
    const pending = Boolean(this.client?.pending);
    this.control('connect').disabled = !context || busy || pending;
    this.control('endpoint').disabled = busy || pending;
    this.control('token').disabled = busy || pending;
    this.control('inspect').disabled = !connected || busy || pending;
    this.control('push').disabled =
      !this.matches(context) || !this.observed?.local.json || busy || pending;
    this.control('pull').disabled =
      !this.matches(context) ||
      !this.observed?.remote.json ||
      !this.observed?.prepared ||
      busy ||
      pending;
    this.control('retry').disabled = !pending || busy;
    if (!this.matches(context)) this.control('preview').hidden = true;
  }
  async perform(action) {
    if (this.working || this.parent.working || this.parent.runtimeBusy()) return;
    const context = this.parent.context();
    if (!context) return;
    this.working = true;
    this.update();
    try {
      context.slots.key(context.slot);
      if (action === 'connect') {
        if (this.client?.pending)
          throw new Error('Resolve the pending upload before changing connections.');
        this.client = new CloudProgressClient(
          this.control('endpoint').value,
          this.control('token').value,
          context.contract.game_id,
        );
        this.control('token').value = '';
        this.observed = null;
        this.control('status').textContent =
          'Connection configured. Compare copies to authenticate and inspect.';
      } else if (action === 'inspect') {
        const local = await context.slots.inspect(context.slot);
        const remote = await this.client.inspect(context.slot);
        if (this.parent.runtime() !== context.owner)
          throw new Error('The game changed; compare copies again.');
        this.observed = { ...context, local, remote, prepared: null };
        // Rust owns full envelope/schema/migration validation. An incompatible
        // remote copy may still be explicitly replaced by a valid local copy.
        let compatibility = 'Remote slot is empty';
        if (remote.json) {
          try {
            this.observed.prepared = JSON.parse(context.owner.prepare_progress(remote.json));
            compatibility = 'Remote progress is compatible';
          } catch (error) {
            compatibility = `Remote progress cannot load: ${String(error).slice(0, 500)}`;
          }
        }
        this.control('preview').textContent = JSON.stringify(
          {
            account: remote.account,
            local: local.json
              ? { revision: local.revision, label: JSON.parse(local.json).label }
              : null,
            remote: remote.json
              ? { revision: remote.revision, label: JSON.parse(remote.json).label }
              : null,
            compatibility,
            migration: this.observed.prepared,
          },
          null,
          2,
        );
        this.control('preview').hidden = false;
        this.control('status').textContent =
          'Copies inspected. Choose a direction; the destination will be replaced only if its revision still matches.';
      } else if (action === 'retry') {
        await this.client.retry();
        this.observed = null;
        this.control('status').textContent =
          'Pending upload resolved. Compare copies again to see the current remote state.';
      } else {
        if (!this.matches(context) || this.client?.pending)
          throw new Error('Compare the current copies before syncing.');
        const observed = this.observed;
        const local = await context.slots.inspect(context.slot);
        if (local.revision !== observed.local.revision)
          throw new Error('Local progress changed; compare copies again.');
        if (this.parent.runtime() !== context.owner)
          throw new Error('The game changed; compare copies again.');
        if (action === 'push') {
          if (!local.json) throw new Error('Local slot is empty.');
          context.owner.prepare_progress(local.json);
          await this.client.mutate('write', context.slot, observed.remote.revision, local.json);
          this.control('status').textContent =
            'Local copy uploaded. Compare copies again before another sync.';
        } else if (action === 'pull') {
          if (!observed.prepared || !observed.remote.json)
            throw new Error('No compatible remote progress was reviewed.');
          const remote = await this.client.inspect(context.slot);
          if (remote.revision !== observed.remote.revision)
            throw new Error('Remote progress changed; compare copies again.');
          if (this.parent.runtime() !== context.owner)
            throw new Error('The game changed; compare copies again.');
          const prepared = JSON.parse(context.owner.prepare_progress(remote.json));
          if (prepared.preparation_hash !== observed.prepared.preparation_hash)
            throw new Error('Progress compatibility changed; review again.');
          await context.slots.write(context.slot, remote.json, observed.local.revision);
          this.parent.inspection = null;
          this.control('status').textContent =
            'Reviewed remote copy saved locally. Inspect and load it separately when ready.';
        } else throw new Error('Unknown cloud action');
        this.observed = null;
      }
    } catch (error) {
      this.control('status').textContent =
        String(error?.message || error).slice(0, 1200) +
        (this.client?.pending
          ? ' Outcome uncertain. Retry the pending upload with the same request.'
          : '');
    } finally {
      this.working = false;
      this.update();
      this.parent.update();
    }
  }
}
