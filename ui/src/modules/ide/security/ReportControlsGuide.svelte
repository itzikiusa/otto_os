<details class="report-guide">
  <summary>What changes a report or a build?</summary>
  <dl>
    <dt>Saved view</dt>
    <dd>Save filters for an existing report on this device for this project.
      Choose <strong>Show</strong> to filter visible rows. Basic exports use version 1 and advanced exports use version 2.</dd>
    <dt>CI policy</dt>
    <dd>The build team sets limits on exported counts in a version 1 policy file.
      A preview only estimates the result. Applying the policy in a pipeline can fail a build.</dd>
    <dt>Detection rule</dt>
    <dd>The report producer supplies the rules. Its version alone cannot identify the rule
      package or advisory data used. You can’t edit those rules here.</dd>
  </dl>
</details>

<style>
  .report-guide {
    max-inline-size: min(100%, 58ch);
    text-align: start;
    font-size: var(--fs-s);
    line-height: 1.5;
    overflow-wrap: anywhere;
  }
  summary { cursor: pointer; color: var(--accent-text); }
  dl { margin: 0; }
  dt { font-weight: 600; margin-block-start: 8px; }
  dd { margin: 0; color: var(--text-dim); }
</style>
