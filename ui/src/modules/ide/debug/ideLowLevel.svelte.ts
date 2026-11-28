// Which low-level view the Debug tool window shows instead of the debugger
// (the Memory view at an address, the Disassembly view at the selected frame).
class LowLevelState {
  view = $state<'memory' | 'disassembly' | null>(null);
  /** Where the Memory view starts (an address or an expression). */
  address = $state('');
  show(view: 'memory' | 'disassembly', address?: string): void {
    this.view = view;
    if (address !== undefined) this.address = address;
  }
  close(): void { this.view = null; }
}
export const lowLevel = new LowLevelState();
