import type { Sample, ViewEvent } from '../src/outputs.js';

export function sampleAcross(sample: Sample): number | undefined {
  return sample.across;
}

export function domainsChanged(detail: ([number, number] | null)[]): ViewEvent {
  return { type: 'domains', detail };
}
