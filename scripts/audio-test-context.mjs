const param = () => ({
  value: 0,
  setValueAtTime(value) {
    this.value = value;
  },
});
export class Context {
  constructor() {
    this.currentTime = 0;
    this.sampleRate = 48000;
    this.state = 'running';
    this.destination = {};
    this.nodes = [];
    this.listener = {
      positionX: param(),
      positionY: param(),
      positionZ: param(),
      forwardX: param(),
      forwardY: param(),
      forwardZ: param(),
      upX: param(),
      upY: param(),
      upZ: param(),
    };
  }
  node(kind) {
    const node = {
      kind,
      connections: [],
      disconnected: false,
      connect(to) {
        this.connections.push(to);
      },
      disconnect() {
        this.disconnected = true;
        this.connections = [];
      },
    };
    this.nodes.push(node);
    return node;
  }
  createGain() {
    return Object.assign(this.node('gain'), { gain: param() });
  }
  createBufferSource() {
    return Object.assign(this.node('source'), {
      playbackRate: param(),
      starts: [],
      start(...args) {
        this.starts.push(args);
      },
      stop() {
        this.stopped = true;
      },
    });
  }
  createBiquadFilter() {
    return Object.assign(this.node('filter'), { frequency: param(), Q: param() });
  }
  createDynamicsCompressor() {
    return Object.assign(
      this.node('compressor'),
      Object.fromEntries(
        ['threshold', 'knee', 'ratio', 'attack', 'release'].map((k) => [k, param()]),
      ),
    );
  }
  createPanner() {
    return Object.assign(this.node('panner'), {
      positionX: param(),
      positionY: param(),
      positionZ: param(),
    });
  }
}
