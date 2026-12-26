<script lang="ts">
  // Settings > Sign-ins (docs/features/sign-ins.md): services behind Cloudflare
  // Access and Entra ID that Otto signs in to by itself. Those that wait for the
  // person come first, with what to do right in the row; the rest are one line.
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import PageBody from '../../lib/components/PageBody.svelte';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import RelTime from '../../lib/components/RelTime.svelte';
  import SigninCard from '../../lib/components/signin/SigninCard.svelte';
  import { signinsApi } from '../../lib/api/signins';
  import type { Signin } from '../../lib/api/types';
  import { confirmer } from '../../lib/confirm.svelte';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { plural } from '../../lib/plural';
  import { CONSUMER_LABEL, isRunning, signinWord, sortSignins, waitsForPerson } from '../../lib/signinModel';
  import { phoneDevice } from '../../lib/stores/phoneDevice.svelte';
  import { followSignins, signins } from '../../lib/stores/signins.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { toastError } from '../../lib/toastError';
  import { sectionLabel } from './sections';
  import SectionIntro from './SectionIntro.svelte';

  void phoneDevice.ensure();
  void signins.load(signins.loaded);
  followSignins();

  const list = $derived(sortSignins(signins.list));
  const canEdit = $derived(!phoneDevice.isPairedPhone);
  const host = (s: Signin): string => {
    try {
      return new URL(s.url).host;
    } catch {
      return s.url;
    }
  };
  /** The card is worth its space when there is something to do or to know. */
  const cardFor = (s: Signin): boolean => isRunning(s) || waitsForPerson(s) || s.state === 'failed';
  const why = (s: Signin): string => (s.state === 'signed_out' && !s.renewing ? (s.message ?? 'Not signed in yet.') : '');

  async function signOut(s: Signin): Promise<void> {
    const users = s.used_by.length ? ` ${s.used_by.map((u) => u.name).join(', ')} can’t be reached until you sign in again.` : '';
    const ok = await confirmer.ask(`Otto forgets the session of “${s.name}”.${users}`, { title: 'Sign out?', confirmLabel: 'Sign out', danger: s.used_by.length > 0 });
    if (ok) await signins.act(s.id, 'Couldn’t sign out', () => signinsApi.signOut(s.id));
  }

  let removing = $state.raw<ReadonlySet<string>>(new Set());
  async function remove(s: Signin): Promise<void> {
    if (removing.has(s.id)) return;
    const users = s.used_by.length ? ` ${plural(s.used_by.length, 'connection')} will have no sign-in: ${s.used_by.map((u) => u.name).join(', ')}.` : '';
    const ok = await confirmer.ask(`Otto forgets “${s.name}” and its session. The account stays in the Keychain.${users}`, { title: 'Delete sign-in?', confirmLabel: 'Delete', danger: true });
    if (!ok) return;
    removing = new Set([...removing, s.id]);
    try {
      await signinsApi.remove(s.id);
      signins.drop(s.id);
      toasts.success('Sign-in deleted', s.name);
    } catch (e) {
      toastError('Couldn’t delete the sign-in', e);
    } finally {
      removing = new Set([...removing].filter((x) => x !== s.id));
    }
  }

  function menu(e: MouseEvent, s: Signin): void {
    ctxMenu.show(e, [
      { label: 'Edit…', icon: 'edit', action: () => signins.edit(s.id) },
      { label: 'Sign out…', icon: 'logout', action: () => void signOut(s), disabled: s.state !== 'signed_in' },
      { separator: true },
      { label: 'Delete…', icon: 'trash', danger: true, action: () => void remove(s) },
    ]);
  }
</script>

<div class="settings-section">
  <PageHeader title={sectionLabel('sign-ins')}>
    {#snippet actions()}
      {#if canEdit && list.length}
        <button type="button" class="btn primary" onclick={() => signins.add()} data-testid="signin-add"><Icon name="plus" size={13} /> Add sign-in</button>
      {/if}
    {/snippet}
  </PageHeader>
  <PageBody width="readable">
    <SectionIntro>
      Services behind Cloudflare Access that ask for your Microsoft (Entra ID) account. Otto opens the page, fills in your
      user name and password and keeps the session in the Keychain. You only confirm the second factor. Agents never see the
      session.
    </SectionIntro>
    <LoadState what="your sign-ins" loading={signins.loading} error={signins.refused ? 'Sign-ins are private to each person, so they can’t be shown here.' : signins.error} empty={!list.length} onretry={signins.refused ? undefined : () => void signins.load()}>
      {#snippet emptyView()}
        <EmptyState
          icon="key"
          title="No sign-ins yet"
          body={canEdit ? 'Add one for each service behind Cloudflare Access, then choose it in the Jenkins, Argo CD or Kubernetes connection.' : 'Add one on the Mac. You can sign in from here.'}
          actionLabel={canEdit ? 'Add sign-in' : undefined}
          actionIcon="plus"
          onaction={canEdit ? () => signins.add() : undefined}
        />
      {/snippet}
      <ul class="list" aria-label="Sign-ins">
        {#each list as s (s.id)}
          {@const word = signinWord(s)}
          <li class="item" data-testid="signin-row" data-state={s.state}>
            <div class="head">
              <h2 class="name" dir="auto">{s.name}</h2>
              <Badge tone={word.tone} label={word.label} live={word.live} status={s.state} />
              <span class="spacer"></span>
              {#if s.state === 'signed_out'}
                <button type="button" class="btn small" disabled={signins.busy.has(s.id) || s.renewing} onclick={() => void signins.start(s.id)}>Sign in</button>
              {/if}
              {#if canEdit}
                <button type="button" class="icon-btn" aria-label="Options for {s.name}" title="Options" aria-haspopup="menu" onclick={(e) => menu(e, s)}><Icon name="more" size={14} /></button>
              {/if}
            </div>
            <p class="meta">
              <span class="mono" dir="ltr">{host(s)}</span>
              {#if s.credential}<span class="mono" dir="ltr">{s.credential.username}</span>{:else}<span class="bad">No account</span>{/if}
              {#if s.state === 'signed_in' && s.expires_at}<span>ends <RelTime iso={s.expires_at} long /></span>
              {:else if s.last_success_at}<span>last signed in <RelTime iso={s.last_success_at} long /></span>{/if}
            </p>
            {#if s.used_by.length}
              <p class="meta">Used by {s.used_by.map((u) => `${u.name} (${CONSUMER_LABEL[u.kind]})`).join(', ')}</p>
            {/if}
            {#if why(s)}<p class="meta">{why(s)}</p>{/if}
            {#if cardFor(s)}<SigninCard signin={s} />{/if}
          </li>
        {/each}
      </ul>
    </LoadState>
  </PageBody>
</div>

<style>
  .list {
    list-style: none;
    margin: 0;
    padding: 0;
    border-block-start: 1px solid var(--separator);
    max-inline-size: var(--settings-col);
  }
  .item {
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
    padding-block: var(--sp-5);
    border-block-end: 1px solid var(--separator);
    min-inline-size: 0;
  }
  .item > :global(.signin-card) {
    margin-block-start: var(--sp-3);
  }
  .head {
    display: flex;
    align-items: center;
    gap: var(--sp-4);
    min-inline-size: 0;
  }
  .name {
    margin: 0;
    font-size: var(--fs-m);
    font-weight: 600;
    min-inline-size: 0;
    overflow-wrap: anywhere;
  }
  .meta {
    display: flex;
    flex-wrap: wrap;
    column-gap: var(--sp-5);
    row-gap: var(--sp-1);
    margin: 0;
    font-size: var(--fs-s);
    line-height: 1.5;
    color: var(--text-dim);
    overflow-wrap: anywhere;
  }
  .meta .bad {
    color: var(--danger);
  }
  .mono {
    font-family: var(--font-mono);
  }
  .spacer {
    flex: 1;
  }
</style>
