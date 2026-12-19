/**
 * The file a coding agent reads before it writes a call.
 *
 * Its content is written by the server, not here, so the file a person downloads and the file an
 * assistant fetches over MCP (`get_janus_md`) are the same file, and both carry the address Janus is
 * configured to answer on rather than whichever one this console was opened at.
 *
 * What stays here is its name, which is a contract rather than a label (the agent looks for the file
 * by it, and the page names it before the server has answered), what it costs to read, and the way
 * a browser saves it.
 */
export const AGENT_FILE_NAME = 'JANUS.md';

/**
 * What the file costs in the agent's context, to the nearest fifty. Four characters to the token is
 * the usual rule for English prose; rounding says this is an order of magnitude, not a measurement.
 */
export function estimateTokens(file: string): number {
  return Math.round(file.length / 4 / 50) * 50;
}

/** Saves the file under the name it has to keep, since the agent looks for it by name. */
export function downloadFile(name: string, content: string) {
  const url = URL.createObjectURL(new Blob([content], { type: 'text/markdown;charset=utf-8' }));
  const link = document.createElement('a');
  link.href = url;
  link.download = name;
  // In the document rather than detached: some browsers ignore a link that was never in the tree.
  document.body.append(link);
  link.click();
  link.remove();
  URL.revokeObjectURL(url);
}
