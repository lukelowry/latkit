export function quantile(values: readonly number[], q: number): number {
  if (!values.length) return 0;
  return [...values].sort((a, b) => a - b)[Math.floor(q * (values.length - 1))]!;
}
