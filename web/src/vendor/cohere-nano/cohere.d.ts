/** The weights: whole in memory, or read from disk as they are asked for. */
export type Weights = { slice(from: number, to: number): Uint8Array; subarray(from: number, to: number): Uint8Array };

export class Cohere {
  static fromBytes(
    device: GPUDevice,
    manifest: unknown,
    weights: Weights,
    opts?: { timestamps?: boolean; maxSeconds?: number },
  ): Promise<Cohere>;
  encode(mel: { data: Float32Array; frames: number }): Promise<number>;
  prompt(language: string, mode: "verbatim" | "clean"): number[];
  decode(prompt: number[], opts?: { maxLength?: number }): Promise<{ ids: number[]; eos: boolean }>;
}
