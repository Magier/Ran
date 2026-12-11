<script lang="ts">
	import Icon from '@iconify/svelte';
	import { isOwnViewerId } from '#lib/participant.js';
	import { timeline } from '#lib/stores/timelineStore.svelte.js';

	const viewers = $derived(Object.values(timeline.viewers));
	let expiryTick = $state(0);
	// Whether a viewer counts as "own" changes over time (grace after switching
	// profiles), so visibility is recomputed here rather than filtered on arrival.
	// While suppressed entries sit in the roster, recheck on a short timer so a
	// viewer that joined under a previous identity becomes visible once its grace
	// expires, without waiting for another roster event.
	$effect(() => {
		const suppressed = viewers.some((viewer) => isOwnViewerId(viewer.viewerId));
		if (!suppressed) return;
		const timer = setInterval(() => (expiryTick += 1), 1_000);
		return () => clearInterval(timer);
	});
	const others = $derived.by(() => {
		void expiryTick;
		return viewers.filter((viewer) => !isOwnViewerId(viewer.viewerId));
	});
	let open = $state(false);
</script>

{#if others.length > 0}
	<div class="fixed right-4 bottom-4 z-50 flex flex-col items-end">
		{#if open}
			<div class="card bg-surface-100-900 mb-2 w-56 space-y-1 p-3 text-sm shadow-xl">
				<h3 class="text-surface-500 text-xs font-semibold tracking-wide uppercase">Watching</h3>
				<ul class="space-y-1">
					{#each others as viewer (viewer.viewerId)}
						<li class="flex items-center gap-2 break-all">
							<Icon icon="mdi:eye-outline" class="size-4 shrink-0" aria-hidden="true" />
							{viewer.label}
						</li>
					{/each}
				</ul>
			</div>
		{/if}
		<button
			type="button"
			class="btn preset-tonal flex items-center gap-2 px-3 py-2 text-sm shadow-lg"
			onclick={() => (open = !open)}
			onblur={() => (open = false)}
			title={others.map((viewer) => viewer.label).join('\n')}
			aria-label="{others.length} watching"
			aria-expanded={open}
		>
			<Icon icon="mdi:eye-outline" class="size-4" aria-hidden="true" />
			{others.length}
		</button>
	</div>
{/if}
