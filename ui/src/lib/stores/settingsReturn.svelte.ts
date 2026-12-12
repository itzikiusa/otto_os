// A short-lived handoff from Settings search to MCP or Skills Lab.
export const settingsReturn = $state({
  lastPage: 'appearance',
  restoreFocus: '',
  returnFromMcp: false,
});
