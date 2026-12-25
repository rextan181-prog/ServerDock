export interface AnsiSegment {
  text: string;
  color?: string;
  bold?: boolean;
}

const ANSI_COLORS: Record<number, string> = {
  30: "#64748B",
  31: "#EF4444",
  32: "#22C55E",
  33: "#F59E0B",
  34: "#3B82F6",
  35: "#C084FC",
  36: "#38BDF8",
  37: "#E2E8F0",
  90: "#64748B",
  91: "#F87171",
  92: "#4ADE80",
  93: "#FBBF24",
  94: "#60A5FA",
  95: "#E879F9",
  96: "#7DD3FC",
  97: "#F8FAFC",
};

// Parses ANSI SGR escape sequences into styled text segments
export function parseAnsiSegments(input: string): AnsiSegment[] {
  const regex = /\x1b\[([0-9;]*)m/g;
  const segments: AnsiSegment[] = [];
  let lastIndex = 0;
  let currentColor: string | undefined;
  let bold = false;

  let match: RegExpExecArray | null;
  while ((match = regex.exec(input)) !== null) {
    if (match.index > lastIndex) {
      segments.push({
        text: input.slice(lastIndex, match.index),
        color: currentColor,
        bold,
      });
    }

    const codes = match[1]
      .split(";")
      .filter((s) => s.length > 0)
      .map((s) => Number.parseInt(s, 10));

    if (codes.length === 0) {
      currentColor = undefined;
      bold = false;
    } else {
      for (const code of codes) {
        if (code === 0 || code === 39) {
          currentColor = undefined;
          if (code === 0) bold = false;
        } else if (code === 1) {
          bold = true;
        } else if (code === 22) {
          bold = false;
        } else if (ANSI_COLORS[code]) {
          currentColor = ANSI_COLORS[code];
        }
      }
    }

    lastIndex = regex.lastIndex;
  }

  if (lastIndex < input.length) {
    segments.push({
      text: input.slice(lastIndex),
      color: currentColor,
      bold,
    });
  }

  if (segments.length === 0) {
    segments.push({ text: input });
  }

  return segments;
}
