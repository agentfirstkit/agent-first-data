import type { CliEventWriter } from "./cli.js";

const unavailable: CliEventWriter = () => {
  throw new Error("process output requires Node.js; supply an explicit event writer");
};

export const processStdoutWriter = unavailable;
export const processStderrWriter = unavailable;
