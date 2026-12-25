import { Pause, Play } from "lucide-react";

export default function PlayPauseIcon({
  isPlaying,
  size,
}: {
  isPlaying: boolean;
  size: number;
}) {
  // The triangle's visual weight sits left of its box, so nudge it without affecting layout.
  return isPlaying ? (
    <Pause size={size} fill="currentColor" aria-hidden />
  ) : (
    <Play
      size={size}
      fill="currentColor"
      style={{ transform: "translateX(5%)" }}
      aria-hidden
    />
  );
}
