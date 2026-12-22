<script lang="ts">
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import { sectionLabel } from './sections';
  import SectionIntro from './SectionIntro.svelte';
  import PageBody from '../../lib/components/PageBody.svelte';
  import { onMount } from 'svelte';
  import { accessApi } from '../../lib/api/access';
  import { api } from '../../lib/api/client';
  import { auth } from '../../lib/stores/auth.svelte';
  import { resourceAccess } from '../../lib/stores/resource-access.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { accessOperations, operationLabel, resourceLabels } from '../../lib/access-options';
  import type { AccessGroup, AccessRole, User, ResourceKind } from '../../lib/api/types';
  import { toasts } from '../../lib/toast.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { guardUnsaved } from '../../lib/leaveGuard';
  import ListDetail from '../../lib/components/side/ListDetail.svelte';
  import ListPane from '../../lib/components/side/ListPane.svelte';
  import SideRow from '../../lib/components/side/SideRow.svelte';
  import SavedElsewhere from './SavedElsewhere.svelte';
  import { usePageLiveQuery } from '../../lib/pagePoll.svelte';
  let groups = $state.raw<AccessGroup[]>([]),
    roles = $state.raw<AccessRole[]>([]),
    users = $state.raw<User[]>([]);
  let selected = $state<AccessGroup | null>(null),
    members = $state.raw<string[]>([]);
  const userById = $derived(new Map(users.map((u) => [u.id, u])));
  const memberSet = $derived(new Set(members));
  const addableUsers = $derived(users.filter((u) => !u.disabled && !memberSet.has(u.id)));
  let name = $state(''),
    description = $state(''),
    memberId = $state(''),
    error = $state('');
  let busy = $state(false);
  type Inventory = 'groups' | 'presets';
  const pending = $state({groups: true, presets: true});
  const failures = $state({groups: '', presets: ''});
  let roleId = $state(''),
    roleName = $state(''),
    roleDescription = $state('');
  let roleKind = $state<ResourceKind>('connection');
  let operations = $state<string[]>([]),
    grantable = $state<string[]>([]);
  let membershipGeneration = 0;
  const loadGeneration = {groups: 0, presets: 0};
  let destroyed = false;
  $effect(() => () => {
    destroyed = true;
    loadGeneration.groups++;
    loadGeneration.presets++;
    membershipGeneration++;
  });
  // Groups and role presets are two list/detail editors; showing one at a
  // time (like Context library's Skills | Souls | Context) keeps ONE primary
  // action on screen instead of two stacked forms each with its own.
  let tab = $state<Inventory>('groups');
  const loading = $derived(pending[tab]);
  const loadError = $derived(failures[tab]);
  /** Phone: the group / preset form is pushed over its list ("‹ Groups"). */
  let phoneOpen = $state(false);
  // Save stays disabled until something changed (layout.md → Settings form).
  const groupDirty = $derived(
    !selected || name.trim() !== selected.name || description.trim() !== (selected.description ?? ''),
  );
  const savedRole = $derived(roles.find((r) => r.id === roleId));
  const sameSet = (a: string[], b: string[]) => a.length === b.length && a.every((x) => b.includes(x));
  const roleDirty = $derived(
    !savedRole ||
      roleName.trim() !== savedRole.name ||
      roleDescription.trim() !== (savedRole.description ?? '') ||
      roleKind !== savedRole.kind ||
      !sameSet(operations, savedRole.operations ?? []) ||
      !sameSet(grantable, savedRole.grantable_operations ?? []),
  );
  async function loadInventory(which: Inventory): Promise<void> {
    const generation = ++loadGeneration[which];
    const current = () => generation === loadGeneration[which];
    pending[which] = true;
    failures[which] = '';
    try {
      if (which === 'groups') {
        const loaded = await Promise.all([accessApi.groups(), api.get<User[]>('/users')]);
        if (!current()) return;
        [groups, users] = loaded;
        if (!selected && groups[0]) void selectGroup(groups[0]);
      } else {
        const loaded = await accessApi.roles();
        if (!current()) return;
        roles = loaded;
        if (!roleId && roles[0]) editRole(roles[0]);
      }
    } catch (e) {
      if (current()) failures[which] = loadErrorText(e);
    } finally {
      if (current()) pending[which] = false;
    }
  }
  function load() {
    return Promise.all([loadInventory('groups'), loadInventory('presets')]);
  }
  /** What another window did to the open item while it has typed edits. */
  let newer = $state<Record<Inventory, '' | 'changed' | 'deleted'>>({ groups: '', presets: '' });
  let missed = false;
  /** Rules changed elsewhere: read the lists again with no loading state. An
   *  untouched form follows the saved item; typed edits stay and say so. */
  async function refresh(): Promise<boolean> {
    if (!auth.isRoot || destroyed) return true;
    if (busy) { missed = true; return true; } // read when the save is done
    if (pending.groups || pending.presets) return true;
    const [g, p, m] = [loadGeneration.groups, loadGeneration.presets, membershipGeneration];
    const open = selected?.id;
    try {
      const [nextGroups, nextUsers, nextRoles, nextMembers] = await Promise.all([
        accessApi.groups(), api.get<User[]>('/users'), accessApi.roles(),
        // A group that is gone has no members to read; the list says so.
        open ? accessApi.members(open).catch(() => null) : null,
      ]);
      if (destroyed || g !== loadGeneration.groups || p !== loadGeneration.presets) return true;
      if (busy) { missed = true; return true; }
      users = nextUsers;
      refreshGroups(nextGroups);
      refreshRoles(nextRoles);
      if (nextMembers && m === membershipGeneration && selected?.id === open) {
        members = nextMembers;
        if (members.includes(memberId)) memberId = '';
      }
      failures.groups = failures.presets = '';
      return true;
    } catch {
      return false;
    }
  }
  function refreshGroups(next: AccessGroup[]) {
    const was = selected;
    const kept = groupDirty;
    groups = next;
    if (!was) return;
    const now = next.find((x) => x.id === was.id);
    if (!now) {
      if (kept) { membershipGeneration++; selected = null; members = []; newer.groups = 'deleted'; }
      else if (next[0]) void selectGroup(next[0]);
      else newGroup();
      return;
    }
    selected = now;
    if (now.name === was.name && (now.description ?? '') === (was.description ?? '')) return;
    if (kept) { newer.groups = 'changed'; return; }
    name = now.name;
    description = now.description ?? '';
  }
  function refreshRoles(next: AccessRole[]) {
    const was = savedRole;
    const kept = roleDirty;
    roles = next;
    if (!was) return;
    const now = next.find((x) => x.id === was.id);
    if (now && JSON.stringify(now) === JSON.stringify(was)) return;
    if (!kept) editRole(now ?? next[0]);
    else if (now) newer.presets = 'changed';
    else { roleId = ''; newer.presets = 'deleted'; }
  }
  /** Drop the typed edits for what is saved now. */
  function showSaved() {
    if (tab === 'presets') { editRole(savedRole); return; }
    if (selected) void selectGroup(selected);
  }
  usePageLiveQuery({ run: refresh, on: ['resource_access_changed'], fallbackMs: 60_000 });
  onMount(() => {
    if (auth.isRoot) void load();
  });
  // Typed-but-unsaved group or preset edits (a blank new form isn't "dirty").
  const leaveDirty = $derived(
    (selected ? groupDirty : !!(name.trim() || description.trim())) ||
      (savedRole ? roleDirty : !!(roleName.trim() || roleDescription.trim() || operations.length)),
  );
  $effect(() => guardUnsaved(() => leaveDirty, { what: 'this group or preset' }));
  $effect(() =>
    resourceAccess.subscribe((change) => {
      if (change.type === 'reset' && change.identity) {
        loadGeneration.groups++;
        loadGeneration.presets++;
        membershipGeneration++;
        groups = [];
        roles = [];
        users = [];
        selected = null;
        members = [];
        name = '';
        description = '';
        editRole();
        void load();
      }
    }),
  );
  async function chooseGroup(group?: AccessGroup) {
    if (busy || (typeof destroyed === 'boolean' && destroyed)) return;
    phoneOpen = true;
    if (group?.id === selected?.id && group) return;
    const dirty = selected ? groupDirty : !!(name.trim() || description.trim());
    if (dirty && !(await confirmer.ask('Switching groups discards your unsaved changes.', { title: 'Discard unsaved changes?', danger: true, confirmLabel: 'Discard', cancelLabel: 'Keep editing' }))) return;
    if (busy || (typeof destroyed === 'boolean' && destroyed)) return;
    if (group) await selectGroup(group);
    else newGroup();
  }
  async function chooseRole(role?: AccessRole) {
    if (busy || (typeof destroyed === 'boolean' && destroyed)) return;
    phoneOpen = true;
    if (role?.id === roleId && role) return;
    const dirty = savedRole ? roleDirty : !!(roleName.trim() || roleDescription.trim() || operations.length);
    if (dirty && !(await confirmer.ask('Switching presets discards your unsaved changes.', { title: 'Discard unsaved changes?', danger: true, confirmLabel: 'Discard', cancelLabel: 'Keep editing' }))) return;
    if (busy || (typeof destroyed === 'boolean' && destroyed)) return;
    editRole(role);
  }
  async function selectGroup(group: AccessGroup) {
    const generation = ++membershipGeneration;
    selected = group;
    newer.groups = '';
    error = '';
    name = group.name;
    description = group.description ?? '';
    members = [];
    memberId = '';
    try {
      const result = await accessApi.members(group.id);
      if (generation === membershipGeneration) members = result;
    } catch (e) {
      if (generation === membershipGeneration) error = `Couldn’t load the members of ${group.name}. ${loadErrorText(e)}`;
    }
  }
  function newGroup() {
    membershipGeneration++;
    error = '';
    newer.groups = '';
    selected = null;
    name = '';
    description = '';
    members = [];
  }
  async function mutate(what: string, action: () => Promise<unknown>, done?: string) {
    if (busy || (typeof destroyed === 'boolean' && destroyed)) return;
    busy = true;
    error = '';
    try {
      await action();
      resourceAccess.invalidate();
      if (done && !(typeof destroyed === 'boolean' && destroyed)) toasts.success(done);
    } catch (e) {
      // Inline, next to the form — the fix is usually in the fields above.
      if (!(typeof destroyed === 'boolean' && destroyed)) error = `Couldn’t ${what}. ${loadErrorText(e)}`;
    } finally {
      busy = false;
      if (missed) { missed = false; void refresh(); }
    }
  }
  async function saveGroup() {
    if (busy) return;
    const target = selected;
    const creating = !target;
    await mutate(creating ? 'create the group' : 'save the group', async () => {
      const g = target
        ? await accessApi.updateGroup(target.id, name.trim(), description.trim() || undefined)
        : await accessApi.createGroup(name.trim(), description.trim() || undefined);
      if (typeof destroyed === 'boolean' && destroyed) return;
      groups = await accessApi.groups();
      if (typeof destroyed === 'boolean' && destroyed) return;
      await selectGroup(g);
    }, creating ? 'Group created' : 'Group saved');
  }
  async function removeGroup() {
    const g = selected;
    if (!g || busy || (typeof destroyed === 'boolean' && destroyed)) return;
    const ok = await confirmer.ask(
      `Delete ${g.name}? Its memberships and rules stop applying, including Deny rules.`,
      { title: 'Delete access group', confirmLabel: 'Delete group', danger: true },
    );
    if (!ok || busy || (typeof destroyed === 'boolean' && destroyed)) return;
    await mutate('delete the group', async () => {
      await accessApi.deleteGroup(g.id);
      if (typeof destroyed === 'boolean' && destroyed) return;
      newGroup();
      groups = await accessApi.groups();
      if (!(typeof destroyed === 'boolean' && destroyed) && groups[0]) void selectGroup(groups[0]);
    }, `Deleted ${g.name}`);
  }
  async function membership(userId: string, add: boolean) {
    const g = selected;
    if (!g || busy || (typeof destroyed === 'boolean' && destroyed)) return;
    if (
      !add &&
      !(await confirmer.ask(
        `Remove ${users.find((u) => u.id === userId)?.display_name ?? 'this member'} from ${g.name}? Both Allow and Deny rules from this group stop applying to them.`,
        { title: 'Remove group member', danger: true, confirmLabel: 'Remove member' },
      ))
    )
      return;
    if (busy || (typeof destroyed === 'boolean' && destroyed)) return;
    await mutate(add ? 'add the member' : 'remove the member', async () => {
      if (add) await accessApi.addMember(g.id, userId);
      else await accessApi.removeMember(g.id, userId);
      if (!(typeof destroyed === 'boolean' && destroyed) && selected?.id === g.id) members = await accessApi.members(g.id);
      memberId = '';
    });
  }
  function editRole(role?: AccessRole) {
    newer.presets = '';
    roleId = role?.id ?? '';
    roleName = role?.name ?? '';
    roleDescription = role?.description ?? '';
    roleKind = role?.kind ?? 'connection';
    operations = [...(role?.operations ?? [])];
    grantable = [...(role?.grantable_operations ?? [])];
  }
  async function saveRole() {
    if (busy) return;
    const targetRoleId = roleId;
    const creating = !targetRoleId;
    await mutate(creating ? 'create the preset' : 'save the preset', async () => {
      const input = {
        name: roleName.trim(),
        description: roleDescription.trim() || null,
        kind: roleKind,
        operations,
        grantable_operations: grantable,
      };
      const result = targetRoleId ? await accessApi.updateRole(targetRoleId, input) : await accessApi.createRole(input);
      if (typeof destroyed === 'boolean' && destroyed) return;
      roles = await accessApi.roles();
      if (typeof destroyed === 'boolean' && destroyed) return;
      // Stay on the preset just saved — by id (two presets may share a name).
      const saved = roles.find((r) => r.id === result.id);
      editRole(saved);
    }, creating ? 'Preset created' : 'Preset saved');
  }
  async function removeRole() {
    const targetRoleId = roleId;
    if (!targetRoleId || busy || (typeof destroyed === 'boolean' && destroyed)) return;
    if (
      !(await confirmer.ask(
        'Delete this preset? Rules that already copied it keep their operations.',
        { title: 'Delete role preset', confirmLabel: 'Delete preset', danger: true },
      ))
    )
      return;
    if (busy || (typeof destroyed === 'boolean' && destroyed)) return;
    await mutate('delete the preset', async () => {
      await accessApi.deleteRole(targetRoleId);
      if (typeof destroyed === 'boolean' && destroyed) return;
      roles = await accessApi.roles();
      if (!(typeof destroyed === 'boolean' && destroyed)) editRole(roles[0]);
    }, 'Preset deleted');
  }
</script>

<!-- The shared row look, drawn here so a row is named by its title and is
     disabled while a save is in flight (selection locks until it returns). -->
{#snippet row(title: string, meta: string | null | undefined, tip: string, on: boolean, pick: () => void)}
  <div class="side-row" class:two-line={!!meta} class:selected={on} class:is-disabled={busy}>
    <button type="button" class="side-row-main" data-side-row aria-label={title} title={tip} aria-current={on ? 'true' : undefined} disabled={busy} onclick={pick}>
      <span class="side-row-text"><span class="side-row-title" dir="auto">{title}</span>{#if meta}<span class="side-row-meta" dir="auto">{meta}</span>{/if}</span>
    </button>
  </div>
{/snippet}

<div class="settings-section">
  <PageHeader
    title={sectionLabel('access-groups')}
    subtitle="Reusable access rules across resources"
  >
    {#snippet tabs()}
      {#if auth.isRoot}
        <div class="segmented" role="group" aria-label="Show">
          <button class:active={tab === 'groups'} aria-pressed={tab === 'groups'} onclick={() => { tab = 'groups'; error = ''; }}>
            Groups{#if !pending.groups && !failures.groups} <span class="count">{groups.length}</span>{/if}
          </button>
          <button class:active={tab === 'presets'} aria-pressed={tab === 'presets'} onclick={() => { tab = 'presets'; error = ''; }}>
            Role presets{#if !pending.presets && !failures.presets} <span class="count">{roles.length}</span>{/if}
          </button>
        </div>
      {/if}
    {/snippet}
  </PageHeader>
  {#if !auth.isRoot}
    <PageBody width="readable"><p class="hint">Only the root account can manage groups and role presets.</p></PageBody>
  {:else}
  <PageBody fill padded={false}>
  <LoadState what={tab === 'groups' ? 'groups and members' : 'role presets'} {loading} error={loadError} empty={loading || !!loadError} rows={4} onretry={() => void loadInventory(tab)}>
    {#if tab === 'groups'}
      <!-- An empty list hides its pane: the page opens on the create form. -->
      <ListDetail module="settings" pane="access-groups" name="Groups" open={phoneOpen} onback={() => (phoneOpen = false)} empty={groups.length === 0}>
        {#snippet list()}
          <ListPane count={groups.length} primary={{ icon: 'plus', label: 'New group', onclick: () => void chooseGroup() }} testid="access-groups-list">
            {#if !selected}
              <SideRow title={name.trim() || 'New group'} meta="Not created yet" selected onclick={() => {}} />
            {/if}
            {#each groups as group (group.id)}
              {@render row(group.name, group.description, group.description ?? group.name, selected?.id === group.id, () => void chooseGroup(group))}
            {/each}
          </ListPane>
        {/snippet}
        <div class="ag-content">
          {#if newer.groups}<SavedElsewhere what="This group" deleted={newer.groups === 'deleted'} disabled={busy} onshow={showSaved} />{/if}
          <section class="access-groups" aria-label="Groups">
            <SectionIntro>
              Groups grant access to resources for users with page access in <strong>Settings → Users</strong>.
            </SectionIntro>
            {#if error}<p class="error" use:announceShown={{ text: error, assertive: true }}><Icon name="warning" size={12} /> {error}</p>{/if}
        <fieldset disabled={busy} class="detail">
          <legend class="detail-title">{selected ? selected.name : 'New group'}</legend>
          <div class="field"><label for="ag-name">Group name</label><input dir="auto" id="ag-name" class="input" bind:value={name} maxlength="120" placeholder="Database readers" /></div>
          <div class="field"><label for="ag-desc">Description</label><textarea dir="auto" id="ag-desc" class="input" bind:value={description} rows="2" placeholder="Read-only access to production databases"></textarea></div>
          <div class="actions">
            {#if selected}<button class="btn small danger" onclick={removeGroup}><Icon name="trash" size={12} /> Delete group…</button>{/if}
            <span class="grow"></span>
            <button
              class="btn primary"
              disabled={!name.trim() || !groupDirty}
              title={!name.trim() ? 'Enter a group name' : !groupDirty ? 'No changes to save' : undefined}
              onclick={saveGroup}
              >{selected ? 'Save group' : 'Create group'}</button
            >
          </div>
          {#if selected}
            <h3 class="sub-title">Members <span class="count">{members.length}</span></h3>
            <p class="hint">
              Membership changes affect all resource rules for this group immediately. Removing
              membership also removes this group’s restrictions.
            </p>
            {#if members.length}
              <div class="members">
                {#each members as id (id)}
                  {@const u = userById.get(id)}
                  <div class="member">
                    <span class="row-name" title={u ? `${u.display_name} (@${u.username})` : id}>{u?.display_name ?? id}{#if u}<span class="dim"> @{u.username}</span>{/if}</span>
                    <button
                      class="btn small ghost"
                      aria-label={`Remove ${u?.display_name ?? id}`}
                      onclick={() => membership(id, false)}>Remove…</button
                    >
                  </div>
                {/each}
              </div>
            {:else}
              <p class="hint">No members yet — add a user below.</p>
            {/if}
            <div class="actions add">
              <div class="field grow">
                <label for="ag-add">Add user</label>
                <select id="ag-add" class="input" bind:value={memberId}
                  ><option value="">Choose a user…</option
                  >{#each addableUsers as user (user.id)}<option
                      value={user.id}>{user.display_name} (@{user.username})</option
                    >{/each}</select
                >
              </div>
              <button class="btn" disabled={!memberId} onclick={() => membership(memberId, true)}
                >Add member</button
              >
            </div>
          {/if}
        </fieldset>
          </section>
        </div>
      </ListDetail>
    {:else}
      <ListDetail module="settings" pane="role-presets" name="Role presets" open={phoneOpen} onback={() => (phoneOpen = false)} empty={roles.length === 0}>
        {#snippet list()}
          <ListPane count={roles.length} primary={{ icon: 'plus', label: 'New preset', onclick: () => void chooseRole() }} testid="role-presets-list">
            {#if !roleId}
              <SideRow title={roleName.trim() || 'New preset'} meta="Not created yet" selected onclick={() => {}} />
            {/if}
            {#each roles as role (role.id)}
              {@render row(role.name, resourceLabels[role.kind], role.name, roleId === role.id, () => void chooseRole(role))}
            {/each}
          </ListPane>
        {/snippet}
        <div class="ag-content">
          {#if newer.presets}<SavedElsewhere what="This preset" deleted={newer.presets === 'deleted'} disabled={busy} onshow={showSaved} />{/if}
          <section class="access-groups" aria-label="Role presets">
            <p class="hint">
              Copy a reusable set of operations into a resource rule. Editing a preset does not change existing rules.
            </p>
            {#if error}<p class="error" use:announceShown={{ text: error, assertive: true }}><Icon name="warning" size={12} /> {error}</p>{/if}
        <fieldset disabled={busy} class="detail">
          <legend class="detail-title">{roleId ? roleName || 'Preset' : 'New preset'}</legend>
          <div class="field"><label for="rp-name">Preset name</label><input dir="auto" id="rp-name" class="input" bind:value={roleName} maxlength="120" placeholder="Read-only analyst" /></div>
          <div class="field"><label for="rp-desc">Preset description</label><textarea dir="auto" id="rp-desc" class="input" bind:value={roleDescription} rows="2"></textarea></div>
          <div class="field"><label for="rp-kind">Resource type</label><select
              id="rp-kind"
              class="input"
              bind:value={roleKind}
              onchange={() => {
                operations = [];
                grantable = [];
              }}
              >{#each Object.entries(resourceLabels) as [kind, label] (kind)}<option value={kind}
                  >{label}</option
                >{/each}</select
            ></div>
          <h3 class="sub-title">Operations</h3>
          <div class="operations">
            {#each accessOperations[roleKind] as op (op)}<label class="checkbox-row"
                ><input type="checkbox" value={op} bind:group={operations} />{operationLabel(
                  op,
                )}</label
              >{/each}
          </div>
          <details>
            <summary>Grantable operations</summary>
            <p class="hint">Operations the subject can delegate to others.</p>
            <div class="operations">
              {#each accessOperations[roleKind] as op (op)}<label class="checkbox-row"
                  ><input type="checkbox" value={op} bind:group={grantable} />{operationLabel(
                    op,
                  )}</label
                >{/each}
            </div>
          </details>
          <div class="actions">
            {#if roleId}<button class="btn small danger" onclick={removeRole}><Icon name="trash" size={12} /> Delete preset…</button>{/if}
            <span class="grow"></span>
            <button
              class="btn primary"
              disabled={!roleName.trim() || !operations.length || !roleDirty}
              title={!roleName.trim() ? 'Enter a preset name' : !operations.length ? 'Pick at least one operation' : !roleDirty ? 'No changes to save' : undefined}
              onclick={saveRole}>{roleId ? 'Save preset' : 'Create preset'}</button
            >
          </div>
        </fieldset>
          </section>
        </div>
      </ListDetail>
    {/if}
  </LoadState>
  </PageBody>
  {/if}
</div>

<style>
  /* Section chrome: shared PageHeader bar + scrolling PageBody. */
  .settings-section {
    container-type: inline-size;
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
  }
  .ag-content {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    padding: 20px 24px 32px;
  }
  .access-groups {
    display: flex;
    flex-direction: column;
    gap: 12px;
    color: var(--text);
    max-width: var(--settings-col);
  }
  .count {
    color: var(--text-dim);
    font-variant-numeric: tabular-nums;
  }
  p {
    margin: 0;
  }
  .sub-title {
    margin: 8px 0 0;
    padding-top: 12px;
    border-top: 1px solid var(--border);
    font-size: var(--fs-m);
    font-weight: 600;
  }
  .hint {
    font-size: var(--fs-s);
    color: var(--text-dim);
    line-height: 1.5;
    max-width: 78ch;
  }
  .dim {
    color: var(--text-dim);
  }
  .detail {
    display: flex;
    flex-direction: column;
    gap: 10px;
    min-width: 0;
    padding: 14px 16px;
    margin: 0;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
  }
  /* Floated so the legend is an ordinary flex item inside the fieldset box
     (not drawn on its border); inline-start keeps it right in RTL. */
  .detail-title {
    float: inline-start;
    inline-size: 100%;
    padding: 0;
    margin: 0;
    margin-block-end: 2px;
    font-size: var(--fs-m);
    font-weight: 600;
  }
  .detail-title + * {
    clear: both;
  }
  .detail .field {
    margin: 0;
  }
  textarea {
    resize: vertical;
  }
  .actions {
    display: flex;
    gap: 8px;
    align-items: flex-end;
    flex-wrap: wrap;
  }
  .grow {
    flex: 1;
    min-width: 0;
  }
  .members {
    display: flex;
    flex-direction: column;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    overflow: hidden;
  }
  .member {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    min-height: 32px;
    padding-block: 2px; padding-inline: 10px 6px;
    font-size: var(--fs-s);
  }
  .member + .member {
    border-top: 1px solid var(--border);
  }
  .operations {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(185px, 1fr));
    gap: 8px;
  }
  .operations .checkbox-row {
    font-size: var(--fs-s);
  }
  .error {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-s);
    color: var(--danger);
  }
  details summary {
    cursor: pointer;
    font-size: var(--fs-s);
  }
  details[open] .operations {
    margin-top: 8px;
  }
  details .hint {
    margin-top: 6px;
  }
  @container (max-width: 640px) {
    .ag-content {
      padding: 14px 16px 24px;
    }
  }
</style>
