// Renderer replacement owns no simulation authority. Keep the old host/session
// alive until the replacement's complete GPU admission has succeeded.
export class RendererRecovery {
  constructor(canvas, { maximum = 3, timeoutMs = 15000, onContextLost = () => {} } = {}) {
    this.canvas = canvas;
    this.maximum = maximum;
    this.timeoutMs = timeoutMs;
    this.attempts = 0;
    this.contextLost = false;
    this.needsRecovery = false;
    this.pending = null;
    canvas.addEventListener('webglcontextlost', (event) => {
      event.preventDefault();
      this.contextLost = true;
      this.needsRecovery = true;
      onContextLost();
    });
    canvas.addEventListener('webglcontextrestored', () => {
      this.contextLost = false;
    });
  }

  lost(renderer) {
    // A draw may observe the dead GL context before the browser dispatches its
    // loss event. Do not misclassify that interval as a validation fault.
    if (
      JSON.parse(renderer.capabilities_json?.() || '{}').backend === 'Gl' &&
      this.canvas.getContext('webgl2')?.isContextLost()
    ) {
      this.contextLost = true;
      this.needsRecovery = true;
    }
    return (
      this.needsRecovery ||
      JSON.parse(renderer.render_status_json?.() || '{"status":"ready"}').status === 'lost'
    );
  }

  recover({ create, admit, publish }) {
    if (this.pending) return this.pending;
    if (++this.attempts > this.maximum)
      return Promise.reject(new Error('GPU recovery limit reached'));
    const controller = new AbortController();
    let expired = false;
    let timer;
    const work = (async () => {
      let candidate;
      try {
        // WebGL restoration must finish before wgpu can request another device.
        const deadline = Date.now() + this.timeoutMs;
        while (this.contextLost) {
          if (expired || Date.now() >= deadline) throw new Error('WebGL restoration timed out');
          await new Promise((resolve) => setTimeout(resolve, 20));
        }
        candidate = await create();
        if (expired) return;
        await admit(candidate, { signal: controller.signal });
        if (expired) return;
        if (
          this.contextLost ||
          JSON.parse(candidate.render_status_json?.() || '{"status":"ready"}').status === 'lost'
        )
          throw new Error('Replacement GPU lost during admission');
        publish(candidate);
        this.needsRecovery = false;
        candidate = null;
      } finally {
        candidate?.free?.();
      }
    })();
    this.pending = Promise.race([
      work,
      new Promise((_, reject) => {
        timer = setTimeout(() => {
          expired = true;
          controller.abort();
          reject(new Error('GPU recovery timed out'));
        }, this.timeoutMs);
      }),
    ]).finally(() => {
      clearTimeout(timer);
      this.pending = null;
    });
    return this.pending;
  }
}
