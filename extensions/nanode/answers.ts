// What a tool gives back to Pi, from the daemon's answer.

import type { Result } from "./socket";

export function text(value: string) {
  return { content: [{ type: "text" as const, text: value }], details: undefined };
}

// A screen tool's answer: `text`, and for a screenshot `image` with base64
// `data`, which Pi sends to the model as an image block.
export function screenResult(result: Result) {
  const content: ({ type: "text"; text: string } | { type: "image"; data: string; mimeType: string })[] = [
    { type: "text", text: String(result.text ?? "") },
  ];
  const image = result.image as { data?: unknown; mime_type?: unknown } | undefined;
  if (image && typeof image.data === "string" && typeof image.mime_type === "string") {
    content.push({ type: "image", data: image.data, mimeType: image.mime_type });
  }
  return { content, details: undefined };
}
