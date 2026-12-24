/**
 * What `clio away` prints (`lines` in `cli/away.rs`), for reading: of each run its time and what
 * Clio said at its end, or `quiet`. The codes of its run, its cause and its end, and the notices,
 * which tell the same run again in the server's words, are the log's.
 */
export const told = (lines: string[], quiet: string): string[] =>
  lines
    .join("\n")
    .replace(/\n\n.*$/s, "")
    .replace(
      /^(\d\d:\d\d) · .* · (?:corrida|run) \S+ · .*(?:\n {2}(.+))?$/gm,
      (_, at: string, words?: string) => `${at} ${words ?? quiet}`,
    )
    .replace(/ (?:en la corrida|in run) \S+ \([^)]*\)| \(clio away on\)/g, "")
    .split("\n");
