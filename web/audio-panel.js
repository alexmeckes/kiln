// Rust resolves cue allocation, clocks and mix gains. This panel authors source
// and fixed-tick preview commands; it never starts or steps the live game.
import {
  contentControls,
  matchesContentObservation,
  populateOptions,
} from './content2d-preview.js';

const AUDIO_MIXER = 'engine.audio_mixer@1';

export function initialAudioMixer(asset) {
  return {
    seed: 1,
    voice_limit: 32,
    buses: {
      master: { gain: 1 },
      effects: { parent: 'master', gain: 1 },
      music: { parent: 'master', gain: 0.6 },
      ui: { parent: 'master', gain: 1 },
      ambience: { parent: 'master', gain: 0.5 },
    },
    cues: asset ? { preview: { bus: 'effects', variants: [{ asset, duration_ticks: 60 }] } } : {},
  };
}

export class AudioPanel {
  constructor({ root, api, context, publish, audition, stop, onError }) {
    Object.assign(this, {
      root,
      api,
      context,
      publish,
      auditionFrame: audition,
      stopAudio: stop,
      onError,
    });
    this.controls = contentControls(root, 'audio');
    this.epoch = 0;
    this.auditionEpoch = 0;
    this.report = null;
    this.sourceObservation = null;
    this.authored = new Map();
    this.publishing = false;
    this.controls.refresh.addEventListener('click', () => this.run(() => this.refresh()));
    this.controls.entity.addEventListener('change', () => this.select());
    this.controls.candidate.addEventListener('input', () => {
      this.invalidate();
      this.populateSourceControls();
    });
    for (const name of ['commands', 'ticks'])
      this.controls[name].addEventListener('input', () => this.invalidate());
    this.controls.bus.addEventListener('change', () => this.run(() => this.showBus()));
    for (const name of ['gain', 'mute', 'solo'])
      this.controls[name].addEventListener('input', () => this.run(() => this.editBus()));
    this.controls.trigger.addEventListener('click', () =>
      this.run(() => this.appendCommand('play')),
    );
    this.controls.transition.addEventListener('click', () =>
      this.run(() => this.appendCommand('music')),
    );
    this.controls.fade.addEventListener('click', () => this.run(() => this.appendCommand('bus')));
    this.controls.clear.addEventListener('click', () => {
      this.controls.commands.value = '[]';
      this.invalidate();
    });
    this.controls.preview.addEventListener('click', () => this.run(() => this.preview()));
    this.controls.audition.addEventListener('click', () => this.run(() => this.audition()));
    this.controls.stop.addEventListener('click', () => this.stopAudition());
    this.controls.apply.addEventListener('click', () => this.run(() => this.apply()));
  }

  async run(operation) {
    try {
      await operation();
    } catch (error) {
      this.controls.status.textContent = error.message;
      this.onError(error);
    }
  }

  invalidate() {
    this.epoch++;
    this.auditionEpoch++;
    this.report = null;
    this.controls.apply.disabled = true;
    this.controls.audition.disabled = true;
    this.stopAudio();
  }

  async refresh() {
    this.invalidate();
    this.controls.preview.disabled = true;
    const epoch = this.epoch;
    const context = this.context();
    if (!context.connected) throw new Error('Audio authoring requires the project service.');
    this.controls.status.textContent = 'Reading audio mixers…';
    const report = await this.api('/api/audio', { action: 'inspect', scene: context.path });
    if (epoch !== this.epoch) return;
    if (!matchesContentObservation(report, this.context())) {
      this.controls.status.textContent = 'The scene changed. Refresh audio mixers again.';
      return;
    }
    this.sourceObservation = report;
    this.authored = new Map(report.mixers.map((mixer) => [mixer.id, mixer]));
    if (context.selected && context.selectedEntity && !this.authored.has(context.selected))
      this.authored.set(context.selected, {
        id: context.selected,
        label: `${context.selectedEntity.label} · new mixer`,
        component: null,
      });
    populateOptions(
      this.root,
      this.controls.entity,
      [...this.authored.values()].map((mixer) => [mixer.id, mixer.label]),
      context.selected,
    );
    this.select();
  }

  select() {
    this.invalidate();
    const source = this.authored.get(this.controls.entity.value);
    this.controls.candidate.value = source
      ? JSON.stringify(source.component || initialAudioMixer(this.context().defaultAudio), null, 2)
      : '';
    this.controls.commands.value = '[]';
    this.controls.ticks.value = 0;
    this.controls.at.value = 0;
    this.controls.receipts.textContent = '';
    this.controls.mix.textContent = '';
    this.populateSourceControls();
    this.controls.preview.disabled = !source;
    this.controls.status.textContent = source
      ? 'Edit the mixer, queue preview commands, then inspect a fixed tick. Audition plays only that sampled mix.'
      : 'Select an entity to create a mixer. Import WAV sounds in Assets first.';
  }

  populateSourceControls() {
    try {
      const source = JSON.parse(this.controls.candidate.value);
      for (const [control, values] of [
        ['bus', source.buses],
        ['cue', source.cues],
        ['music', source.music?.states],
      ])
        populateOptions(
          this.root,
          this.controls[control],
          Object.keys(values || {}).map((name) => [name, name]),
          this.controls[control].value,
        );
      this.controls.trigger.disabled = !Object.keys(source.cues || {}).length;
      this.controls.transition.disabled = !Object.keys(source.music?.states || {}).length;
      this.showBus();
    } catch {
      // Draft JSON may be incomplete. The shared Rust operation validates it.
    }
  }

  showBus() {
    const source = JSON.parse(this.controls.candidate.value);
    const bus = source.buses?.[this.controls.bus.value];
    this.controls.gain.value = bus?.gain ?? 1;
    this.controls.mute.checked = bus?.mute ?? false;
    this.controls.solo.checked = bus?.solo ?? false;
  }

  editBus() {
    const source = JSON.parse(this.controls.candidate.value);
    const bus = source.buses?.[this.controls.bus.value];
    if (!bus) throw new Error('Choose an authored mixer bus.');
    Object.assign(bus, {
      gain: Number(this.controls.gain.value),
      mute: this.controls.mute.checked,
      solo: this.controls.solo.checked,
    });
    this.controls.candidate.value = JSON.stringify(source, null, 2);
    this.invalidate();
  }

  appendCommand(action) {
    const commands = JSON.parse(this.controls.commands.value);
    if (!Array.isArray(commands) || commands.length >= 128)
      throw new Error('Audio previews allow at most 128 ordered commands.');
    const command = { action, at: Number(this.controls.at.value) };
    if (action === 'play') {
      command.cue = this.controls.cue.value;
      if (this.controls.position.value.trim())
        command.options = { position: JSON.parse(this.controls.position.value) };
    } else if (action === 'music') {
      Object.assign(command, {
        state: this.controls.music.value,
        quantize_ticks: Number(this.controls.quantize.value),
        fade_ticks: Number(this.controls.duration.value),
      });
    } else if (action === 'bus') {
      Object.assign(command, {
        bus: this.controls.bus.value,
        gain: Number(this.controls.target.value),
        fade_ticks: Number(this.controls.duration.value),
      });
    }
    commands.push(command);
    commands.sort((left, right) => left.at - right.at);
    this.controls.commands.value = JSON.stringify(commands, null, 2);
    this.controls.ticks.value = Math.max(Number(this.controls.ticks.value), command.at);
    this.invalidate();
  }

  async preview() {
    this.invalidate();
    const epoch = this.epoch;
    const context = this.context();
    if (!matchesContentObservation(this.sourceObservation, context))
      throw new Error(
        'The audio draft belongs to an older scene observation. Refresh and reconsider the edit.',
      );
    const report = await this.api('/api/audio', {
      action: 'preview',
      scene: context.path,
      entity: this.controls.entity.value,
      document_revision: this.sourceObservation.document_revision,
      validation_catalog: this.sourceObservation.validation_catalog,
      candidate: JSON.parse(this.controls.candidate.value),
      commands: JSON.parse(this.controls.commands.value),
      ticks: Number(this.controls.ticks.value),
    });
    if (epoch !== this.epoch) return;
    if (!matchesContentObservation(report, this.context())) {
      this.controls.status.textContent =
        'The scene changed during preview. Refresh before applying.';
      return;
    }
    this.report = report;
    this.controls.apply.disabled = !report.operations.length;
    this.controls.audition.disabled = false;
    this.controls.mix.textContent = JSON.stringify(report.preview.mix, null, 2);
    this.controls.receipts.textContent = JSON.stringify(report.preview.decisions, null, 2);
    this.controls.status.textContent = `Tick ${report.ticks} · isolated audio decisions · ${report.operations.length ? 'candidate ready to apply' : 'source unchanged'}`;
  }

  async audition() {
    const report = this.report;
    const epoch = this.epoch;
    if (!matchesContentObservation(report, this.context())) {
      this.invalidate();
      throw new Error('Audio preview is stale. Refresh and preview before auditioning.');
    }
    const auditionEpoch = ++this.auditionEpoch;
    await this.auditionFrame(report.preview.mix);
    // Invalidation and Stop already cancel the old device generation. Its late
    // completion cannot stop a newer audition or claim to be playing again.
    if (auditionEpoch !== this.auditionEpoch) return;
    if (epoch !== this.epoch || !matchesContentObservation(report, this.context())) {
      this.stopAudio();
      return;
    }
    this.controls.status.textContent = `Auditioning the mix sampled at tick ${report.ticks}. Gameplay remains separate.`;
  }

  stopAudition() {
    this.auditionEpoch++;
    this.stopAudio();
    this.controls.status.textContent = 'Audition stopped.';
  }

  async apply() {
    if (this.publishing) return;
    const report = this.report;
    if (!matchesContentObservation(report, this.context())) {
      this.invalidate();
      throw new Error('Audio preview is stale. Refresh and preview before applying.');
    }
    if (!report.operations.length) throw new Error('The audio preview has no source changes.');
    this.publishing = true;
    this.controls.apply.disabled = true;
    try {
      await this.publish(report);
      await this.refresh();
    } finally {
      this.publishing = false;
    }
  }

  observation() {
    return {
      report: this.report,
      can_apply: Boolean(
        !this.publishing &&
        this.report?.operations.length &&
        matchesContentObservation(this.report, this.context()),
      ),
    };
  }
}
