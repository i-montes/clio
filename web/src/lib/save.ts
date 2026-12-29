/** A title, as a file's name. */
// eslint-disable-next-line no-control-regex
export const nameOf = (title: string) => title.replace(/[\\/:*?"<>|\u0000-\u001f]+/g, " ").replace(/\s+/g, " ").trim().slice(0, 100) || "documento";

export function download(file: File) {
  const a = document.createElement("a");
  a.href = URL.createObjectURL(file);
  a.download = file.name;
  a.click();
  // Safari reads it after the click.
  setTimeout(() => URL.revokeObjectURL(a.href), 60_000);
}

export const canSend = (file: File) => typeof navigator.canShare === "function" && navigator.canShare({ files: [file] });
