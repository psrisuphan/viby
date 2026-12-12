import { describe, expect, it } from "vitest";
import { artworkCacheKey } from "./useArtwork";

describe("artworkCacheKey", () => {
  it("keeps thumbnail, standard, and fullscreen variants separate", () => {
    expect(artworkCacheKey("track", 128)).not.toBe(
      artworkCacheKey("track", 384),
    );
    expect(artworkCacheKey("track", 384)).not.toBe(
      artworkCacheKey("track", 768),
    );
    expect(artworkCacheKey("a", 128)).not.toBe(artworkCacheKey("b", 128));
  });
});
