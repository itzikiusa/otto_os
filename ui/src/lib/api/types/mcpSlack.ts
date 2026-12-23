// Slack's part of the MCP approval contract (docs/contracts/api.md CP24, CP41a).
import type { Id } from './core';

/** A rule that lets agents act AS A PERSON in Slack. */
export interface McpSlackAsMeRef {
  team: string;
  slack_member_id: string;
  /** Every channel and direct message, in every workspace; else one channel. */
  everywhere: boolean;
  mine: boolean;
}

/** Read-only simulation of an agent's Slack write approval gate. */
export interface McpSlackPreview {
  decision: 'denied' | 'mandatory' | 'matched' | 'allowed' | 'ask' | 'unavailable';
  reason: string;
  rule_id?: Id;
  bot_channel_id?: string | null;
  personal_target?: { team: string; channel: string; slack_member_id: string } | null;
}
