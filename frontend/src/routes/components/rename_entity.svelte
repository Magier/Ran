<script lang="ts">
	import { tick } from 'svelte';

	let { name, onsave }: { name: string; onsave: (value: string) => Promise<void> } = $props();
	let editing = $state(false);
	let draft = $state('');
	let saving = $state(false);
	let error = $state('');
	let input = $state<HTMLInputElement>();
	let previousFocus: HTMLElement | null;

	async function start(event: KeyboardEvent) {
		if (
			event.key !== 'F2' ||
			editing ||
			event.repeat ||
			event.defaultPrevented ||
			event.ctrlKey ||
			event.metaKey ||
			event.altKey ||
			event.shiftKey
		)
			return;
		if (
			document.querySelector('[role="dialog"], dialog[open]')?.getClientRects().length ||
			(event.target instanceof HTMLElement &&
				(event.target.isContentEditable ||
					event.target.closest('input, textarea, select, [role="dialog"], dialog')))
		)
			return;
		event.preventDefault();
		previousFocus = document.activeElement instanceof HTMLElement ? document.activeElement : null;
		draft = name;
		error = '';
		editing = true;
		await tick();
		input?.focus();
		input?.select();
	}

	async function close() {
		editing = false;
		await tick();
		previousFocus?.focus();
	}

	async function save(event: SubmitEvent) {
		event.preventDefault();
		if (saving) return;
		saving = true;
		error = '';
		try {
			await onsave(draft);
			await close();
		} catch (cause) {
			error = cause instanceof Error ? cause.message : 'Rename failed';
		} finally {
			saving = false;
		}
	}
</script>

<svelte:window onkeydown={start} />

{#if editing}
	<form class="flex min-w-0 flex-wrap items-center gap-1" onsubmit={save}>
		<input
			aria-label="Display name"
			class="input min-w-0"
			bind:this={input}
			bind:value={draft}
			disabled={saving}
			onkeydown={(event) => {
				if (event.key === 'Escape') {
					event.stopPropagation();
					event.preventDefault();
					void close();
				}
			}}
		/>
		<button class="btn btn-sm" type="submit" disabled={saving}>Save</button>
		<button class="btn btn-sm" type="button" disabled={saving} onclick={close}>Cancel</button>
		{#if error}<span role="alert">{error}</span>{/if}
	</form>
{/if}
