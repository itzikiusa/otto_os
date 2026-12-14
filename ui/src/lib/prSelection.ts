// Git owns PR tabs. A report can follow the foreground selection after
// Git consumes a deep link without loading the Git workspace itself.
type Selection = (repoId: string) => number | null;
export let selectedPullRequest: Selection = () => null;
export function bindPullRequestSelection(read: Selection): void {
  selectedPullRequest = read;
}
