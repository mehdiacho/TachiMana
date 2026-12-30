import { describe, expect, it } from "vitest";
import { ebookFileUrl, ebookResUrl } from "./ebook";

describe("ebook URL helpers", () => {
  it("builds tm:// and http://tm.localhost/ URLs for file and resources", () => {
    expect(ebookFileUrl(42, false)).toBe("tm://ebook/42/file");
    expect(ebookFileUrl(42, true)).toBe("http://tm.localhost/ebook/42/file");
    expect(ebookResUrl(42, "OEBPS/images/cover image.png", false)).toBe(
      "tm://ebook/42/res/OEBPS/images/cover%20image.png",
    );
    expect(ebookResUrl(42, "/OEBPS/styles/main.css", true)).toBe(
      "http://tm.localhost/ebook/42/res/OEBPS/styles/main.css",
    );
  });
});
