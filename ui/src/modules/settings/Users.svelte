<script lang="ts">
  import { announce, announceShown } from '../../lib/announce.svelte';
  import { plural } from '../../lib/plural';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import { toastError } from '../../lib/toastError';
  import { sectionLabel } from './sections';
  import PageBody from '../../lib/components/PageBody.svelte';
  // Users admin (root): create/disable users + per-workspace role matrix + feature grants.
  import { api } from '../../lib/api/client';
  import type { GrantEntry, MemberEntry, User, UserGrantsResp, WorkspaceRole } from '../../lib/api/types';
  import type { Capability, Feature } from '../../lib/api/types';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import Skeleton from '../../lib/components/Skeleton.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import { copyUserJson, copyUsername } from './userCopy';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import { loadErrorText } from '../../lib/loadError'; import { useResourceSync } from '../../lib/resourceSync.svelte';
  import { usePageLiveQuery } from '../../lib/pagePoll.svelte';

  let users: User[] = $state.raw([]);
  let loading = $state(true);
  let loadError = $state('');
  let createOpen = $state(false);
  let createError = $state('');
  let newUsername = $state('');
  let newDisplay = $state('');
  let newPassword = $state('');
  let busy = $state(false);
  // The daemon's floor (the same one Onboarding shows): the sheet used to
  // say 6 and enable Create at 6, so every 6–9 character password failed.
  const MIN_PASSWORD = 10;

  /** Filter text for the user list. */
  let userFilter = $state('');

  const filteredUsers = $derived.by(() => {
    const q = userFilter.trim().toLowerCase();
    if (!q) return users;
    return users.filter(
      (u) =>
        u.username.toLowerCase().includes(q) ||
        u.display_name.toLowerCase().includes(q),
    );
  });

  // role matrix
  let matrixError = $state('');

  let matrixWs: string = $state('');
  let members: MemberEntry[] = $state.raw([]);
  let matrixLoading = $state(false);

  // Both views use a full membership replacement for each workspace.
  let membershipAxis: 'workspace' | 'user' = $state('workspace');
  /** Selected user for the by-user view. */
  let memberUserId: string = $state('');
  /** workspace id → its full member list. Loaded for the by-user view. */
  let allMembers: Record<string, MemberEntry[]> = $state.raw({});
  let allMembersLoading = $state(false);
  let allMembersError = $state('');
  /** Workspace ids currently mid-save (disables that row's buttons). */
  let savingWs: string[] = $state.raw([]);
  const savingWsSet = $derived(new Set(savingWs));
  let roleSaving = $state(false);
  const savingRoles = $derived(roleSaving || savingWs.length > 0);
  // Both views replace a complete member list. A late read from an inactive
  // view must never replace a list accepted by the active editor.
  let membershipRead = 0;
  // Reopening A after B must not join A’s superseded request.
  const readMembers = (id: string) => api.get<MemberEntry[]>(`/workspaces/${encodeURIComponent(id)}/members`, undefined, { noDedupe: true });

  // Every loader below takes `background`: access changed elsewhere, so read
  // again with no loading state, keep what is shown if that fails, and drop
  // the answer if a save here changed the list meanwhile.

  /** Load every workspace's member list (by-user view needs them all). */
  async function loadAllMembers(background = false): Promise<boolean> {
    const quiet = background && !allMembersLoading;
    const before = quiet ? allMembers : null; // an effect calls this: read it only when needed
    const read = ++membershipRead;
    if (!quiet) { allMembersLoading = true; allMembersError = ''; }
    try {
      const pairs = await Promise.all(ws.workspaces.map(async (w) => [w.id, await readMembers(w.id)] as const));
      if (read !== membershipRead) return true;
      if (quiet && allMembers !== before) return (accessMissed = true);
      allMembers = Object.fromEntries(pairs);
      allMembersError = '';
      return true;
    } catch (e) {
      // Membership updates replace the full list. Never substitute an empty
      // list for an unreadable workspace, or the next edit removes its users.
      if (read === membershipRead && !quiet) allMembersError = loadErrorText(e);
      return false;
    } finally {
      if (read === membershipRead) allMembersLoading = false;
    }
  }

  function roleIn(wsId: string, userId: string): WorkspaceRole | 'none' {
    return allMembers[wsId]?.find((m) => m.user_id === userId)?.role ?? 'none';
  }

  /** Set (or clear) `userId`'s role in one workspace. */
  async function setRoleIn(wsId: string, userId: string, role: WorkspaceRole | 'none'): Promise<boolean> {
    if (membershipAxis !== 'user' || roleSaving || allMembersLoading || allMembersError || !allMembers[wsId] || savingWs.includes(wsId)) return false;
    if (roleIn(wsId, userId) === role) return true;
    const current = allMembers[wsId] ?? [];
    const next = current.filter((m) => m.user_id !== userId);
    if (role !== 'none') next.push({ user_id: userId, username: '', display_name: '', role });
    savingWs = [...savingWs, wsId];
    try {
      const saved = await api.put<MemberEntry[]>(`/workspaces/${encodeURIComponent(wsId)}/members`, {
        members: next.map((m) => ({ user_id: m.user_id, role: m.role })),
      });
      allMembers = { ...allMembers, [wsId]: saved };
      // Keep the by-workspace view honest when it's showing the same workspace.
      if (matrixWs === wsId) members = saved;
      flashSaved('roles');
      return true;
    } catch (e) {
      toastError('Couldn’t change the workspace role', e);
      return false;
    } finally {
      savingWs = savingWs.filter((id) => id !== wsId);
    }
  }

  /** Give the selected user the same role in EVERY workspace (or remove them). */
  async function setRoleEverywhere(role: WorkspaceRole | 'none'): Promise<void> {
    const userId = memberUserId;
    if (!userId || savingWs.length || allMembersLoading || allMembersError) return;
    const targets = ws.workspaces.filter((w) => roleIn(w.id, userId) !== role);
    if (targets.length === 0) return;
    // Removing revokes access everywhere at once and drops the role history:
    // irreversible from here, so it asks first (patterns §6).
    if (role === 'none') {
      const name = users.find((u) => u.id === userId)?.username ?? 'this user';
      const ok = await confirmer.ask(
        `Remove @${name} from ${plural(targets.length, 'workspace')}? They lose access to each one immediately; their roles there are not kept.`,
        { title: 'Remove from all workspaces', confirmLabel: 'Remove', danger: true },
      );
      if (!ok || memberUserId !== userId) return;
    }
    const results = await Promise.all(targets.map((w) => setRoleIn(w.id, userId, role)));
    const updated = results.filter(Boolean).length;
    if (updated !== targets.length) {
      toasts.error('Some workspace roles were not updated', `${updated} of ${targets.length} workspaces updated. Retry to apply the remaining changes.`);
      return;
    }
    toasts.success(
      role === 'none' ? 'Removed from all workspaces' : `Set to ${role} in all workspaces`,
      `${plural(targets.length, 'workspace')} updated`,
    );
  }

  const memberWsCount = $derived(
    memberUserId ? ws.workspaces.filter((w) => roleIn(w.id, memberUserId) !== 'none').length : 0,
  );

  // ---- feature grant matrix -----------------------------------------------
  import { FEATURE_LABELS, ALL_FEATURES, CAP_LABEL, CAP_OPTIONS, ROLE_LABEL, roleOptions } from './featureGrants';
  /** Selected user for the grant matrix (non-root only). */
  let grantUserId: string = $state('');
  /** Working copy of grants for the selected user: feature → capability. */
  let grantMap: Record<string, Capability> = $state.raw({});
  let grantLoading = $state(false);
  // Grants replace the entire feature list. Only allow one write at a time.
  let grantSaving = $state(false);
  // A failed grants load must never show every feature as "None" — the next
  // click would then write that over the user's real grants.
  let grantError = $state('');

  // Quiet inline "Saved" beside the section that just applied a change.
  let savedIn = $state<'roles' | 'grants' | null>(null);
  let savedTimer: ReturnType<typeof setTimeout> | undefined;
  function flashSaved(which: 'roles' | 'grants'): void {
    savedIn = which; announce('Saved'); // a11y-6-01: announced at the state edge
    clearTimeout(savedTimer);
    savedTimer = setTimeout(() => { savedTimer = undefined; savedIn = null; }, 1800);
  }
  $effect(() => () => { clearTimeout(savedTimer); savedTimer = undefined; });

  /** The non-root users available to manage grants for. */
  const nonRootUsers = $derived(users.filter((u) => !u.is_root));

  $effect(() => { void loadUsers(); });
  // Users added/changed/removed elsewhere; a picked user removed elsewhere falls back to the first one.
  useResourceSync({ kinds: ['user'], refetch: () => loadUsers(true), openId: () => grantUserId || memberUserId, has: (id) => users.some((u) => u.id === id), onOpenDeleted: () => { grantUserId = ''; memberUserId = ''; } });

  /** Grants or workspace roles changed elsewhere. During a save here they are read once it ends. */
  let accessMissed = $state(false);
  $effect(() => { if (accessMissed && !grantSaving && !savingRoles) { accessMissed = false; void refreshAccess(); } });
  async function refreshAccess(): Promise<boolean> {
    if (grantSaving || savingRoles) accessMissed = true;
    const read = await Promise.all([
      !grantUserId || !auth.isRoot || grantSaving || loadGrants(grantUserId, true),
      savingRoles || (membershipAxis === 'user' ? loadAllMembers(true) : !matrixWs || loadMatrix(matrixWs, true)),
    ]);
    return read.every(Boolean);
  }
  usePageLiveQuery({ run: refreshAccess, on: ['resource_access_changed'], fallbackMs: 60_000 });

  $effect(() => { if (matrixWs === '' && ws.workspaces.length > 0) matrixWs = ws.workspaces[0].id; });

  $effect(() => {
    if (membershipAxis === 'workspace') {
      if (matrixWs) void loadMatrix(matrixWs); else matrixLoading = false;
    } else {
      matrixLoading = false; if (ws.workspaces.some(w => !allMembers[w.id])) void loadAllMembers();
    }
    return () => { membershipRead++; };
  });

  async function loadMatrix(id: string, background = false): Promise<boolean> {
    const quiet = background && !matrixLoading;
    const before = quiet ? members : null;
    const read = ++membershipRead;
    if (!quiet) { matrixLoading = true; matrixError = ''; }
    try {
      const m = await readMembers(id);
      if (read !== membershipRead || matrixWs !== id) return true;
      if (quiet && members !== before) return (accessMissed = true);
      members = m;
      matrixError = '';
      if (allMembers[id]) allMembers = { ...allMembers, [id]: m };
      return true;
    } catch (e) {
      if (read === membershipRead && matrixWs === id && !quiet) {
        members = [];
        matrixError = loadErrorText(e);
      }
      return false;
    } finally {
      if (read === membershipRead && matrixWs === id) matrixLoading = false;
    }
  }

  $effect(() => {
    const first = nonRootUsers[0];
    if (!first) return;
    if (auth.isRoot && !grantUserId) grantUserId = first.id;
    if (!memberUserId) memberUserId = first.id;
  });

  // Moving to another user or view also dismisses the previous save receipt.
  $effect(() => { void [grantUserId, membershipAxis, memberUserId, matrixWs]; savedIn = null; });

  // Reload the grant map whenever the selected grant user changes.
  $effect(() => {
    const id = grantUserId;
    if (id === '') { grantRead++; grantLoading = false; grantMap = {}; return; }
    void loadGrants(id);
  });

  let grantRead = 0;
  async function loadGrants(id: string, background = false): Promise<boolean> {
    const quiet = background && !grantLoading;
    const read = ++grantRead;
    const active = () => grantUserId === id && grantRead === read;
    if (!quiet) {
      grantLoading = true;
      grantError = '';
      grantMap = {};
    }
    const before = quiet ? grantMap : null;
    try {
      const resp = await api.get<UserGrantsResp>(`/users/${encodeURIComponent(id)}/grants`, undefined, { noDedupe: true });
      if (!active()) return true;
      if (quiet && grantMap !== before) return (accessMissed = true);
      const m: Record<string, Capability> = {};
      for (const g of resp.grants) m[g.feature] = g.capability as Capability;
      grantMap = m;
      grantError = '';
      return true;
    } catch (e) {
      if (active() && !quiet) grantError = loadErrorText(e);
      return false;
    } finally {
      if (active()) grantLoading = false;
    }
  }

  let usersSeq = 0; async function loadUsers(background = false): Promise<void> {
    const quiet = background && !loading;
    const seq = ++usersSeq; if (!quiet) loading = true;
    try {
      const next = await api.get<User[]>('/users');
      if (seq === usersSeq) { users = next; loadError = ''; }
    } catch (e) { if (seq === usersSeq && !quiet) loadError = loadErrorText(e); }
    finally { if (seq === usersSeq) loading = false; }
  }

  function openCreate(): void {
    newUsername = newDisplay = newPassword = '';
    createError = '';
    createOpen = true;
  }

  async function createUser(): Promise<void> {
    if (busy || newUsername.trim() === '' || newPassword.length < MIN_PASSWORD) return;
    busy = true;
    createError = '';
    try {
      const u = await api.post<User>('/users', {
        username: newUsername.trim(),
        password: newPassword,
        display_name: newDisplay.trim() === '' ? null : newDisplay.trim(),
      });
      users = [...users, u];
      createOpen = false;
      newUsername = newDisplay = newPassword = '';
      toasts.success('User created', u.username);
    } catch (e) {
      // Inline, in the sheet — the fix (another username) happens there.
      createError = loadErrorText(e);
    } finally {
      busy = false;
    }
  }

  const togglingIds = new Set<string>();
  let usersDestroyed = false;
  $effect(() => () => { usersDestroyed = true; });
  async function toggleDisabled(u: User): Promise<void> {
    if ((typeof togglingIds !== 'undefined' && togglingIds.has(u.id)) || (typeof usersDestroyed === 'boolean' && usersDestroyed)) return;
    if (typeof togglingIds !== 'undefined') togglingIds.add(u.id);
    try {
      const updated = await api.patch<User>(`/users/${encodeURIComponent(u.id)}`, { disabled: !u.disabled });
      if (typeof usersDestroyed === 'boolean' && usersDestroyed) return;
      users = users.map((x) => (x.id === u.id ? updated : x));
      toasts.success(updated.disabled ? `Disabled @${u.username}` : `Enabled @${u.username}`, updated.disabled ? 'They can no longer sign in.' : 'They can sign in again.');
    } catch (e) { if (!(typeof usersDestroyed === 'boolean' && usersDestroyed)) toastError(`Couldn’t ${u.disabled ? 'enable' : 'disable'} @${u.username}`, e); }
    finally { if (typeof togglingIds !== 'undefined') togglingIds.delete(u.id); }
  }

  let impersonatingId: string | null = $state(null), impersonatingConfirm = false;
  async function doImpersonate(u: User): Promise<void> {
    if (impersonatingId || (typeof impersonatingConfirm === 'boolean' && impersonatingConfirm) || (typeof usersDestroyed === 'boolean' && usersDestroyed)) return;
    if (typeof impersonatingConfirm === 'boolean') impersonatingConfirm = true;
    let ok = false;
    try {
      ok = await confirmer.ask(`Act as "${u.display_name}" (@${u.username})? You will see their sessions and data until you stop impersonating.`, { title: 'Impersonate user', confirmLabel: 'Impersonate', danger: false });
    } finally { if (typeof impersonatingConfirm === 'boolean') impersonatingConfirm = false; }
    if (!ok || impersonatingId || (typeof usersDestroyed === 'boolean' && usersDestroyed)) return;
    impersonatingId = u.id;
    try { await auth.impersonate(u.id); if (!(typeof usersDestroyed === 'boolean' && usersDestroyed)) toasts.success(`Now acting as @${u.username}`); }
    catch (e) { if (!(typeof usersDestroyed === 'boolean' && usersDestroyed)) toastError(`Couldn’t impersonate @${u.username}`, e); }
    finally { impersonatingId = null; }
  }

  function roleOf(userId: string): WorkspaceRole | 'none' {
    return members.find((m) => m.user_id === userId)?.role ?? 'none';
  }

  /** A role write in flight (members PUT is a full replace: a second click
   *  racing the first would undo it), with the workspace it was made for. */
  async function setRole(userId: string, role: WorkspaceRole | 'none'): Promise<void> {
    if (membershipAxis !== 'workspace' || savingRoles || matrixLoading || matrixError || !matrixWs) return;
    // Capture the workspace: the picker can change while the PUT is in flight,
    // and A's reply must never be cached or shown as B's (the next click
    // would then PUT A's members into B, dropping B's users).
    const wsId = matrixWs;
    const next = members.filter((m) => m.user_id !== userId);
    if (role !== 'none') {
      const u = users.find((x) => x.id === userId);
      next.push({
        user_id: userId,
        username: u?.username ?? '?',
        display_name: u?.display_name ?? '?',
        role,
      });
    }
    roleSaving = true;
    try {
      const saved = await api.put<MemberEntry[]>(`/workspaces/${encodeURIComponent(wsId)}/members`, {
        members: next.map((m) => ({ user_id: m.user_id, role: m.role })),
      });
      if (matrixWs === wsId) members = saved;
      // Keep the by-user view's cache honest too.
      if (allMembers[wsId]) allMembers = { ...allMembers, [wsId]: saved };
      flashSaved('roles');
    } catch (e) {
      toastError('Couldn’t change the workspace role', e);
    } finally {
      roleSaving = false;
    }
  }

  function grantCapOf(feature: Feature): Capability {
    return grantMap[feature] ?? 'none';
  }

  /** Apply one feature's capability now; revert the cell if the write fails. */
  async function setGrantCap(feature: Feature, cap: Capability): Promise<void> {
    const userId = grantUserId;
    if (!userId || grantLoading || grantError || grantSaving || grantCapOf(feature) === cap) return;
    const before = grantMap;
    const next = { ...grantMap, [feature]: cap };
    grantMap = next;
    grantSaving = true;
    try {
      const grants: GrantEntry[] = ALL_FEATURES
        .filter((f) => next[f] && next[f] !== 'none')
        .map((f) => ({ feature: f, capability: next[f] }));
      await api.put(`/users/${encodeURIComponent(userId)}/grants`, { grants });
      if (grantUserId === userId) flashSaved('grants');
    } catch (e) {
      if (grantUserId === userId) grantMap = before;
      toastError(`Couldn’t change access to ${FEATURE_LABELS[feature]}`, e);
    } finally {
      grantSaving = false;
    }
  }

  function userMenu(e: MouseEvent, u: User): void {
    const items: MenuItem[] = [
      { label: `@${u.username}`, disabled: true },
      { separator: true },
      { label: 'Copy @username', icon: 'copy', action: () => void copyUsername(u) },
      { label: 'Copy as JSON', icon: 'copy', action: () => void copyUserJson(u) },
    ];
    if (!u.is_root) {
      if (u.id !== auth.realUser?.id && !u.disabled) {
        items.push({ separator: true }, { label: 'Impersonate…', icon: 'user', disabled: !!impersonatingId, action: () => void doImpersonate(u) });
      }
      // Account changes (`PATCH /users/{id}`) are root-only on the daemon; a
      // Users:Admin keeps the list, impersonation and the Sessions section.
      if (auth.isRoot) items.push({ separator: true }, {
        label: u.disabled ? 'Enable account' : 'Disable account',
        icon: u.disabled ? 'unlock' : 'lock',
        danger: !u.disabled,
        action: () => void toggleDisabled(u),
      });
    }
    ctxMenu.show(e, items);
  }
</script>

<div class="settings-section">
  <PageHeader title={sectionLabel('users')} subtitle={auth.isRoot ? 'Root manages accounts and per-workspace roles' : 'Accounts and per-workspace roles; only root creates, disables or grants'}>
    {#snippet actions()}
      {#if auth.isRoot}
        <button class="btn small primary" data-icon="plus" onclick={openCreate}><Icon name="plus" size={12} /> New user</button>
      {/if}
    {/snippet}
  </PageHeader>
  <PageBody width="readable">

  <LoadState what="users" {loading} error={loadError} empty={users.length === 0} rows={3} onretry={() => void loadUsers()}>
    <h2 class="section-title first">Accounts</h2>
    {#if users.length > 5}
      <div class="user-filter-row">
        <input dir="ltr"
          class="input filter"
          type="search"
          placeholder="Filter users…"
          aria-label="Filter users"
          bind:value={userFilter}
        />
        <span class="dim count">{filteredUsers.length} of {users.length}</span>
      </div>
    {/if}
    <div class="card user-table">
      {#each filteredUsers as u (u.id)}
        <div class="user-row" class:disabled={u.disabled}>
          <span class="avatar" aria-hidden="true">{u.display_name.slice(0, 1).toUpperCase()}</span>
          <div class="grow">
            <div class="u-name">
              <span class="u-text" title={u.display_name}>{u.display_name}</span>
              {#if u.is_root}<span class="chip">Root</span>{/if}
              {#if u.disabled}<span class="chip bad">Disabled</span>{/if}
              {#if u.id === auth.realUser?.id}<span class="dim you">you</span>{/if}
            </div>
            <div class="u-sub">@{u.username}</div>
          </div>
          {#if auth.isRoot && !u.is_root && u.disabled}
            <button class="btn small" onclick={() => void toggleDisabled(u)}>Enable</button>
          {/if}
          <button
            class="icon-btn"
            title={`Actions for @${u.username}`}
            aria-label={`Actions for @${u.username}`}
            onclick={(e) => userMenu(e, u)}
          >
            <Icon name="more" size={14} />
          </button>
        </div>
      {:else}
        <div class="matrix-empty dim">No users match “{userFilter.trim()}”.</div>
      {/each}
    </div>

    {#if nonRootUsers.length === 0}
      <div class="no-members">
        <EmptyState
          icon="user"
          title="Only the root account so far"
          body="Add a user to give them their own sign-in, then choose which workspaces they reach and which features they can use."
        />
      </div>
    {:else}
    <div class="title-row">
      <h2 class="section-title">Workspace roles</h2>
      {#if savedIn === 'roles'}<span class="saved"><Icon name="check" size={12} /> Saved</span>{/if}
    </div>
    <p class="sub">
      A user only reaches the workspaces they’re a member of. Switch to <b>By user</b> to grant one
      account several workspaces at once.
    </p>
    <div class="urow controls">
      <div class="segmented axis" role="group" aria-label="View roles">
        <button
          class:active={membershipAxis === 'workspace'}
          aria-pressed={membershipAxis === 'workspace'}
          onclick={() => (membershipAxis = 'workspace')}
          disabled={savingRoles}
          data-testid="membership-axis-workspace"
        >
          By workspace
        </button>
        <button
          class:active={membershipAxis === 'user'}
          aria-pressed={membershipAxis === 'user'}
          onclick={() => (membershipAxis = 'user')}
          disabled={savingRoles}
          data-testid="membership-axis-user"
        >
          By user
        </button>
      </div>
      {#if membershipAxis === 'workspace'}
        <select class="input picker" bind:value={matrixWs} aria-label="Workspace" disabled={roleSaving}>
          {#each ws.workspaces as w (w.id)}
            <option value={w.id}>{w.name}</option>
          {/each}
        </select>
      {:else}
        <select class="input picker" bind:value={memberUserId} aria-label="User" disabled={grantSaving || savingRoles} onchange={e => { if (auth.isRoot) grantUserId = e.currentTarget.value; }}>
          {#each nonRootUsers as u (u.id)}
            <option value={u.id}>{u.display_name} (@{u.username})</option>
          {/each}
        </select>
      {/if}
    </div>

    <p class="dim" role="status">
      {#if membershipAxis === 'user' && memberUserId === grantUserId && auth.isRoot}
        Feature grants for @{nonRootUsers.find(u => u.id === memberUserId)?.username} ·
        {grantLoading ? 'Checking…' : grantError ? 'Unknown. Retry under Feature grants.' : 'Loaded. Review individual features below.'}
      {:else}
        Workspace roles are only part of access. {auth.isRoot ? 'Check each user’s feature grants below.' : 'Ask the owner to verify feature grants.'}
      {/if}
    </p>
    {#if membershipAxis === 'workspace'}
      {#if matrixLoading}
        <Skeleton rows={3} height={32} />
      {:else if matrixError}
        <LoadState what="this workspace’s members" error={matrixError} empty onretry={() => void loadMatrix(matrixWs)} />
      {:else}
        <div class="card matrix">
          <div class="matrix-head">
            <span>User</span>
            <span>Role in workspace</span>
          </div>
          {#each nonRootUsers as u (u.id)}
            <div class="matrix-row">
              <span class="ws-label" class:dim={u.disabled} title={`${u.display_name} (@${u.username})`}>{u.display_name} <span class="dim">@{u.username}</span></span>
              <div class="segmented" role="group" aria-label={`Role for @${u.username}`}>
                {#each roleOptions as r (r)}
                  <button
                    class:active={roleOf(u.id) === r}
                    aria-pressed={roleOf(u.id) === r}
                    disabled={u.disabled || roleSaving}
                    title={u.disabled ? 'Enable the account to change its role' : undefined}
                    onclick={() => setRole(u.id, r)}
                  >
                    {ROLE_LABEL[r]}
                  </button>
                {/each}
              </div>
            </div>
          {/each}
        </div>
      {/if}
    {:else if allMembersLoading}
      <Skeleton rows={4} height={32} />
    {:else if allMembersError}
      <LoadState what="workspace memberships" error={allMembersError} empty onretry={() => void loadAllMembers()} />
    {:else}
      <div class="urow controls">
        <span class="dim">
          Member of {memberWsCount} of {plural(ws.workspaces.length, 'workspace')}
        </span>
        <span class="grow"></span>
        <span class="dim">Set all workspaces to</span>
        <div class="segmented" role="group" aria-label="Set the role in every workspace">
          {#each roleOptions.filter((r) => r !== 'none') as r (r)}
            <button
              disabled={savingWs.length > 0}
              onclick={() => void setRoleEverywhere(r)}
            >
              {ROLE_LABEL[r]}
            </button>
          {/each}
        </div>
        <!-- Removal is not a role value: kept out of the picker, styled as
             destructive, and confirmed before it runs. -->
        <button
          class="btn small danger"
          disabled={savingWs.length > 0 || memberWsCount === 0}
          onclick={() => void setRoleEverywhere('none')}
        >
          Remove from all…
        </button>
      </div>
      <div class="card matrix">
        <div class="matrix-head">
          <span>Workspace</span>
          <span>Role</span>
        </div>
        {#each ws.workspaces as w (w.id)}
          <div class="matrix-row">
            <span class="ws-label" title={w.root_path}>
              {w.name} <span class="dim">{w.root_path}</span>
            </span>
            <div class="segmented" role="group" aria-label={`Role in ${w.name}`}>
              {#each roleOptions as r (r)}
                <button
                  class:active={roleIn(w.id, memberUserId) === r}
                  aria-pressed={roleIn(w.id, memberUserId) === r}
                  disabled={savingWsSet.has(w.id)}
                  onclick={() => void setRoleIn(w.id, memberUserId, r)}
                >
                  {ROLE_LABEL[r]}
                </button>
              {/each}
            </div>
          </div>
        {:else}
          <div class="matrix-empty dim">No workspaces yet.</div>
        {/each}
      </div>
    {/if}

    <!-- Feature grant matrix (root only: GET/PUT /users/{id}/grants are root) -->
    {#if auth.isRoot}
    <div class="title-row">
      <h2 class="section-title">Feature grants</h2>
      {#if savedIn === 'grants'}<span class="saved"><Icon name="check" size={12} /> Saved</span>{/if}
    </div>
    <p class="sub">
      What each non-root user can do per feature; a change applies as soon as you click it. None = no access; root
      always has admin everywhere.
    </p>

    <div class="urow controls">
      <select class="input picker" bind:value={grantUserId} aria-label="User to grant features to" disabled={grantSaving}>
        {#each nonRootUsers as u (u.id)}
          <option value={u.id}>{u.display_name} (@{u.username})</option>
        {/each}
      </select>
    </div>

    {#if grantLoading}
      <Skeleton rows={5} height={32} />
    {:else if grantError}
      <LoadState what="this user’s feature grants" error={grantError} empty onretry={() => void loadGrants(grantUserId)} />
    {:else}
      <div class="card grant-matrix">
        <div class="grant-head">
          <span>Feature</span>
          <span>Access</span>
        </div>
        {#each ALL_FEATURES as feat (feat)}
          <div class="grant-row">
            <span class="grant-label">{FEATURE_LABELS[feat]}</span>
            <div class="segmented" role="group" aria-label={`Access to ${FEATURE_LABELS[feat]}`}>
              {#each CAP_OPTIONS as c (c)}
                <button
                  class:active={grantCapOf(feat) === c}
                  aria-pressed={grantCapOf(feat) === c}
                  disabled={grantSaving}
                  onclick={() => void setGrantCap(feat, c)}
                >{CAP_LABEL[c]}</button>
              {/each}
            </div>
          </div>
        {/each}
      </div>
    {/if}
    {/if}
    {/if}
  </LoadState>
  </PageBody>
</div>

{#if createOpen}
  <Modal title="New user" onclose={() => (createOpen = false)}>
    <form
      id="new-user-form"
      onsubmit={(e) => {
        e.preventDefault();
        void createUser();
      }}
    >
      <div class="field">
        <label for="nu-user">Username</label>
        <input dir="auto" id="nu-user" class="input" bind:value={newUsername} spellcheck="false" autocomplete="off" placeholder="dana" />
        <span class="hint">They sign in with this; shown as @username.</span>
      </div>
      <div class="field">
        <label for="nu-display">Display name <span class="dim">(optional)</span></label>
        <input dir="auto" id="nu-display" class="input" bind:value={newDisplay} placeholder="Dana Cohen" />
      </div>
      <div class="field">
        <label for="nu-pass">Password</label>
        <input id="nu-pass" class="input" type="password" bind:value={newPassword} autocomplete="new-password" aria-describedby="nu-pass-hint" />
        <span class="hint" id="nu-pass-hint" class:bad={newPassword.length > 0 && newPassword.length < MIN_PASSWORD}>At least {MIN_PASSWORD} characters{#if newPassword.length > 0 && newPassword.length < MIN_PASSWORD}{' '}({newPassword.length}/{MIN_PASSWORD}){/if}. Share it with them privately.</span>
      </div>
      {#if createError}<p class="form-err" use:announceShown={{ text: `Couldn’t create the user. ${createError}`, assertive: true }}><strong>Couldn’t create the user.</strong> {createError}</p>{/if}
    </form>
    {#snippet footer()}
      <button class="btn" onclick={() => (createOpen = false)}>Cancel</button>
      <button
        class="btn primary"
        type="submit"
        form="new-user-form"
        disabled={busy || newUsername.trim() === '' || newPassword.length < MIN_PASSWORD}
        title={newUsername.trim() === '' ? 'Enter a username' : newPassword.length < MIN_PASSWORD ? `Enter a password of at least ${MIN_PASSWORD} characters` : undefined}
      >
        {busy ? 'Creating…' : 'Create user'}
      </button>
    {/snippet}
  </Modal>
{/if}

<style>
  /* Section chrome: shared PageHeader bar + scrolling PageBody. */
  .settings-section {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
  }
  .section-title {
    margin: 24px 0 6px;
  }
  .section-title.first {
    margin-top: 0;
  }
  .sub {
    margin: 0 0 10px;
    font-size: var(--fs-s);
    color: var(--text-dim);
    max-width: var(--settings-col);
  }
  .dim {
    color: var(--text-dim);
  }
  .urow {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .controls {
    max-width: var(--settings-col);
    flex-wrap: wrap;
    margin-bottom: 10px;
    font-size: var(--fs-s);
  }
  .picker {
    flex: 0 1 380px;
    min-width: 0;
  }
  .grow {
    flex: 1;
    min-width: 0;
  }
  .user-filter-row {
    display: flex;
    align-items: center;
    gap: 10px;
    margin-bottom: 10px;
  }
  .filter {
    max-width: 260px;
  }
  .count {
    font-size: var(--fs-xs);
  }
  .user-table,
  .matrix,
  .grant-matrix {
    max-width: var(--settings-col);
    overflow: hidden;
  }
  .user-row {
    display: flex;
    align-items: center;
    gap: 12px;
    padding-block: 8px; padding-inline: 14px 10px;
    min-width: 0;
  }
  .user-row + .user-row {
    border-top: 1px solid var(--border);
  }
  .user-row.disabled .avatar,
  .user-row.disabled .u-name .u-text {
    opacity: var(--disabled-opacity);
  }
  .avatar {
    flex-shrink: 0;
    width: 28px;
    height: 28px;
    border-radius: 50%;
    background: var(--surface-2);
    border: 1px solid var(--border);
    color: var(--text);
    font-size: var(--fs-s);
    font-weight: 600;
    display: grid;
    place-items: center;
  }
  .u-name {
    font-size: var(--fs-m);
    font-weight: 500;
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
  }
  .u-text {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .you {
    font-size: var(--fs-xs);
    font-weight: 400;
  }
  .u-sub {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .no-members {
    max-width: var(--settings-col);
    margin-top: 16px;
  }
  .matrix-head,
  .grant-head {
    display: flex;
    justify-content: space-between;
    padding: 8px 14px;
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: 0.06em;
    color: var(--text-dim);
    border-bottom: 1px solid var(--border);
  }
  .matrix-row,
  .grant-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    padding: 6px 14px;
    min-height: 36px;
    font-size: var(--fs-s);
  }
  .matrix-row + .matrix-row,
  .grant-row + .grant-row {
    border-top: 1px solid var(--border);
  }
  .matrix-row .segmented,
  .grant-row .segmented {
    flex-shrink: 0;
  }
  .matrix-empty {
    padding: 16px;
    text-align: center;
    font-size: var(--fs-s);
  }
  .segmented.axis {
    flex: 0 0 auto;
  }
  /* Workspace name + its root path on one line; the path is what disambiguates
     two same-named repos, so keep it visible but let it clip rather than push
     the role buttons out of the card. */
  .ws-label {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  /* Section title + its transient "Saved" note on one line. */
  .title-row {
    display: flex;
    align-items: center;
    gap: 10px;
    max-width: var(--settings-col);
    margin-top: 24px;
  }
  .title-row .section-title {
    margin: 0;
  }
  .title-row + .sub {
    margin-top: 6px;
  }
  .saved {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    font-size: var(--fs-s);
    color: var(--success);
  }
  .grant-label {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .hint.bad {
    color: var(--danger);
  }
  .form-err {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--danger);
  }
  @media (max-width: 640px) {
    .matrix-row,
    .grant-row {
      flex-wrap: wrap;
    }
  }
</style>
