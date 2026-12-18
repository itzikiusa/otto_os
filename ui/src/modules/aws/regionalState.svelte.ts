// Service-scoped regional warning + pagination cursor state for EC2, EKS, and
// RDS so switching between services never overwrites another service's regional
// errors (keys include service + account + region).

import type { AwsRegionError } from '../../lib/api/types';

export type RegionalService = 'ec2' | 'eks' | 'rds';

export function regionalKey(service: RegionalService, accountId: string, region: string): string {
  return `${service}:${accountId}:${region}`;
}

/** A token keeps the empty list navigable even without a local filter.
 * All-regions fan-out has no single regional cursor. */
export function regionalEmptyPage(token: string | null, allRegions: boolean, error: string) {
  if (!token || allRegions) return 'empty';
  return error ? 'retry' : 'more';
}

class AwsRegionalState {
  errors: Record<string, AwsRegionError[]> = $state.raw({});
  nextTokens: Record<string, string | null> = $state.raw({});
  private revision = -1;

  syncRevision(rev: number): void {
    if (this.revision === rev) return;
    this.revision = rev;
    this.errors = {};
    this.nextTokens = {};
  }

  getErrors(service: RegionalService, accountId: string, region: string): AwsRegionError[] {
    return this.errors[regionalKey(service, accountId, region)] ?? [];
  }

  setErrors(
    service: RegionalService,
    accountId: string,
    region: string,
    list: AwsRegionError[] | undefined,
  ): void {
    const key = regionalKey(service, accountId, region);
    this.errors = { ...this.errors, [key]: list ?? [] };
  }

  getNextToken(service: RegionalService, accountId: string, region: string): string | null {
    return this.nextTokens[regionalKey(service, accountId, region)] ?? null;
  }

  setNextToken(
    service: RegionalService,
    accountId: string,
    region: string,
    token: string | null | undefined,
  ): void {
    const key = regionalKey(service, accountId, region);
    this.nextTokens = { ...this.nextTokens, [key]: token ?? null };
  }
}

export const awsRegional = new AwsRegionalState();
