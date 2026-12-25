import React, { useId } from "react";

interface SparklineChartProps {
  values: number[];
  max?: number;
  color: string;
  height?: number;
}

export const SparklineChart: React.FC<SparklineChartProps> = ({
  values,
  max,
  color,
  height = 28,
}) => {
  const gradId = useId();
  const width = 160;
  const slots = 60;

  if (values.length === 0) {
    return (
      <svg
        viewBox={`0 0 ${width} ${height}`}
        className="w-full overflow-visible"
        style={{ height }}
        preserveAspectRatio="none"
      >
        <line
          x1={0}
          y1={height - 1}
          x2={width}
          y2={height - 1}
          stroke="#222A35"
          strokeWidth={1}
        />
      </svg>
    );
  }

  const peak = max && max > 0 ? max : Math.max(...values, 1);
  const padded =
    values.length < slots
      ? [...Array(slots - values.length).fill(0), ...values]
      : values.slice(-slots);

  const coords = padded.map((v, i) => {
    const x = (i / (slots - 1)) * width;
    const clamped = Math.min(Math.max(v / peak, 0), 1);
    const y = height - 2 - clamped * (height - 4);
    return `${x.toFixed(1)},${y.toFixed(1)}`;
  });

  const linePath = `M ${coords.join(" L ")}`;
  const areaPath = `${linePath} L ${width},${height} L 0,${height} Z`;

  return (
    <svg
      viewBox={`0 0 ${width} ${height}`}
      className="w-full"
      style={{ height }}
      preserveAspectRatio="none"
    >
      <defs>
        <linearGradient id={gradId} x1="0" y1="0" x2="0" y2="1">
          <stop offset="0%" stopColor={color} stopOpacity="0.28" />
          <stop offset="100%" stopColor={color} stopOpacity="0.02" />
        </linearGradient>
      </defs>
      <path d={areaPath} fill={`url(#${gradId})`} />
      <path
        d={linePath}
        fill="none"
        stroke={color}
        strokeWidth="1.5"
        vectorEffect="non-scaling-stroke"
      />
    </svg>
  );
};
