/** The fixed v2 MCP surface at /mcp/http?mode=code. */
export type McpCodeCall =
  | { name: 'otto_search'; arguments: { query?: string; queries?: string[]; names?: string[];
      groups?: string[]; match?: 'auto' | 'all' | 'any' | 'exact'; schemas?: boolean; limit?: number; offset?: number } }
  | { name: 'otto_execute'; arguments: { code: string } };

/** CP24b. Searches the global switches, including disabled tools. */
export interface McpFindToolsReq {
  queries: string[];
  source?: 'all' | 'builtins' | 'ui' | 'native' | 'rest';
  offset?: number;
}
export interface McpFindToolsResp {
  names: string[];
  total: number;
  next_offset: number | null;
}
