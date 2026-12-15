import { expect, it } from "vitest";
import { normalizeQueueUrl } from "./url";

it.each([
  "https://youtu.be/A_b-3/",
  "http://youtu.be/A_b-3?si=test#t=2",
  "https://m.youtube.com/watch?v=A_b-3&t=3",
  " https://YOUTUBE.COM:443/watch?feature=foo&v=A_b-3 ",
  "http://www.youtube.com/watch?v=A_b-3#comments",
])("canonicalizes a single video %s", (raw) => {
  expect(normalizeQueueUrl(raw)).toBe("https://www.youtube.com/watch?v=A_b-3");
});

it.each([
  [" HTTPS://Example.COM:443/#fragment ", "https://example.com"],
  ["http://EXAMPLE.com:80/Path/?X=Y#part", "http://example.com/Path/?X=Y"],
  ["https://example.com/?", "https://example.com/?"],
  ["https://youtube.com/watch?v=X&list=PL#x", "https://youtube.com/watch?v=X&list=PL"],
  ["https://youtu.be/x/?list=", "https://youtu.be/x/?list="],
  ["https://youtu.be/x/y", "https://youtu.be/x/y"],
  ["https://youtu.be:444/x", "https://youtu.be:444/x"],
  ["https://youtube.com/watch?v=a%2Fb", "https://youtube.com/watch?v=a%2Fb"],
  [" bad link#fragment ", "bad link#fragment"],
])("mirrors Rust for %s", (raw, expected) => {
  expect(normalizeQueueUrl(raw)).toBe(expected);
});
