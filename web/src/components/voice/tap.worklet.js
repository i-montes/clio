// The microphone's sound as it comes, 1024 samples at a time. It is copied as it is (Vite does
// not compile it), so it is plain JavaScript.
registerProcessor(
  "tap",
  class extends AudioWorkletProcessor {
    buf = new Float32Array(1024);
    at = 0;
    process([input]) {
      const x = input[0];
      if (x) {
        this.buf.set(x, this.at);
        this.at += x.length;
        if (this.at === this.buf.length) {
          this.port.postMessage(this.buf, [this.buf.buffer]);
          this.buf = new Float32Array(1024);
          this.at = 0;
        }
      }
      return true;
    }
  },
);
