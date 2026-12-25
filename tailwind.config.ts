import type { Config } from "tailwindcss";

export default {
  content: ["./index.html", "./src/**/*.{js,ts,jsx,tsx}"],
  theme: {
    extend: {
      colors: {
        bg: {
          app: "#090B0E",
          panel: "#11151B",
          elevated: "#171C24",
        },
        border: {
          subtle: "#222A35",
          strong: "#2E3948",
        },
        status: {
          online: "#22C55E",
          transition: "#F59E0B",
          offline: "#64748B",
          crashed: "#EF4444",
        },
        accent: {
          primary: "#38BDF8",
          muted: "#1E293B",
        },
      },
      fontFamily: {
        sans: ["Inter", "Segoe UI", "system-ui", "sans-serif"],
        mono: ["JetBrains Mono", "Cascadia Code", "Consolas", "monospace"],
      },
      borderRadius: {
        DEFAULT: "4px",
        sm: "2px",
        md: "4px",
        lg: "4px",
      },
    },
  },
  plugins: [],
} satisfies Config;
