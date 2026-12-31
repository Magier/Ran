<script lang="ts">
	import { attackFlowFilename, buildCampaignFlowDownload } from '#lib/campaignFlow.js';
	import { getCampaignState } from '#lib/components/CampaignState.svelte.js';
	import { showToast } from '#lib/components/toaster.js';
	import { saveFile } from '#lib/io.js';
	import PlanPickerModal from '#lib/modals/PlanPickerModal.svelte';
	import {
		buildPlanDownload,
		defaultPlanDescription,
		defaultPlanName,
		planFilename
	} from '#lib/planDownload.js';
	import { getRanAPI } from '#lib/ran_api.js';
	import { timeline } from '#lib/stores/timelineStore.svelte.js';
	import { uiPreferences } from '#lib/stores/uiPreferences.svelte.js';
	import type { PlanSummary } from '#lib/api/index.js';
	import Icon from '@iconify/svelte';
	import { Dialog, Menu, Portal } from '@skeletonlabs/skeleton-svelte';
	import { onMount, tick } from 'svelte';
	import {
		createParticipant,
		getBrowserParticipant,
		initializeParticipants,
		loadParticipants,
		selectBrowserParticipant,
		type Participant
	} from '#lib/participant.js';

	let participant = $state<Participant>();
	let profiles = $state<Participant[]>([]);
	let showProfiles = $state(false);
	let profilesLoading = $state(false);
	let profileSaving = $state(false);
	let profileError = $state('');
	let profileName = $state('');
	let profileKind = $state<Participant['kind']>('human');

	async function refreshProfiles(refresh = false) {
		profilesLoading = true;
		profileError = '';
		try {
			profiles = await (refresh ? loadParticipants() : initializeParticipants());
			participant = getBrowserParticipant();
		} catch (error) {
			profileError = (error as Error).message;
		} finally {
			profilesLoading = false;
		}
	}

	function chooseProfile(profile: Participant | undefined) {
		selectBrowserParticipant(profile);
		ranAPI.refreshViewerIdentity();
		participant = getBrowserParticipant();
		showProfiles = false;
	}

	async function saveProfile() {
		if (!profileName.trim()) return;
		profileSaving = true;
		profileError = '';
		try {
			const profile = await createParticipant(profileName.trim(), profileKind);
			profiles = [...profiles, profile];
			chooseProfile(profile);
			profileName = '';
		} catch (error) {
			profileError = (error as Error).message;
		} finally {
			profileSaving = false;
		}
	}

	onMount(() => {
		void refreshProfiles();
	});

	const campaignState = getCampaignState();
	const ranAPI = getRanAPI();

	let showAttackFlow = $state(false);
	let omitCommands = $state(false);
	let attackFlowSaving = $state(false);

	async function saveAttackFlow() {
		const profile = omitCommands ? 'redacted-commands' : 'detection';
		attackFlowSaving = true;
		try {
			const data = await ranAPI.ExportAttackFlow(profile);
			await saveFile(data, attackFlowFilename(), 'application/json');
			showAttackFlow = false;
		} catch (error) {
			showToast('Failed to save Attack Flow', (error as Error).message, 'error');
		} finally {
			attackFlowSaving = false;
		}
	}

	let showPlanPicker = $state(false);
	let showSavePlan = $state(false);
	let planName = $state('');
	let planFileName = $state('');
	let planFileNameOverridden = $state(false);
	let planDescription = $state('');
	let planIncludeFailed = $state(false);
	let planSaving = $state(false);
	let planNameInput: HTMLInputElement;
	let plansLoading = $state(false);
	let plans = $state<PlanSummary[]>([]);

	async function openPlanPicker() {
		plans = [];
		plansLoading = true;
		showPlanPicker = true;
		try {
			plans = await ranAPI.ListPlans();
		} catch (error) {
			showToast('Failed to list plans', (error as Error).message, 'error');
			showPlanPicker = false;
		} finally {
			plansLoading = false;
		}
	}

	async function loadPlan(plan: PlanSummary) {
		try {
			await ranAPI.LoadPlan(plan.filename);
			showToast('Plan started', plan.name, 'success');
		} catch (error) {
			showToast('Failed to load plan', (error as Error).message, 'error');
		} finally {
			showPlanPicker = false;
		}
	}

	async function savePlan() {
		const name = planName.trim();
		if (!name) return;
		planSaving = true;
		try {
			const download = buildPlanDownload(
				await ranAPI.ExportPlan(planIncludeFailed, name, planDescription),
				name,
				new Date(),
				planFileName
			);
			saveFile(download.data, download.filename, download.mimeType);
			showToast(
				'Plan saved',
				planIncludeFailed
					? 'Successful and failed actions were exported in execution order.'
					: 'Successful actions were exported in execution order.',
				'success'
			);
			showSavePlan = false;
		} catch (error) {
			showToast('Failed to save plan', (error as Error).message, 'error');
		} finally {
			planSaving = false;
		}
	}

	async function openSavePlan() {
		const now = new Date();
		planName = defaultPlanName(now);
		planFileName = planFilename(planName);
		planFileNameOverridden = false;
		planDescription = defaultPlanDescription(now);
		planIncludeFailed = false;
		showSavePlan = true;
		await tick();
		planNameInput.focus();
		planNameInput.select();
	}

	function onMenuClick(event: { value: string }) {
		let { value } = event;

		switch (value) {
			case 'profiles':
				showProfiles = true;
				void refreshProfiles(true);
				break;
			case 'toggle_auto_open_read_files':
				break;
			case 'reset':
				campaignState.reset();
				timeline.clear();
				break;
			case 'load_plan':
				openPlanPicker();
				break;
			case 'save_plan':
				openSavePlan();
				break;
			case 'attack_flow':
				omitCommands = false;
				showAttackFlow = true;
				break;
			case 'save_flow':
				campaignState
					.GetFlow()
					.then((flow) => {
						const download = buildCampaignFlowDownload(flow);
						saveFile(download.data, download.filename, download.mimeType);
					})
					.catch((error) => {
						console.error('Error getting flow:', error);
						showToast('Failed to save flow', `Could not get flow: ${error.message}`, 'error');
					});
				break;
			default:
				console.log('Unknown menu item:', value);
				break;
		}
	}
</script>

<Menu onSelect={onMenuClick}>
	<Menu.Trigger class="btn hover:preset-tonal text-xl">
		<Icon icon="game-icons:fishing-net" rotate={90} class="fill-token h-6 w-6 -scale-x-100" />
		Ran
	</Menu.Trigger>
	<Portal>
		<Menu.Positioner class="z-[110]">
			<Menu.Content class="z-[110]">
				<Menu.ItemGroup>
					<Menu.ItemGroupLabel>Settings</Menu.ItemGroupLabel>
					<Menu.Item value="profiles">
						<Menu.ItemText>
							<span class="flex items-center gap-2" title={participant?.id}>
								<Icon
									icon={participant?.kind === 'agent' ? 'mdi:robot-outline' : 'mdi:account-outline'}
								/>
								{participant ? (participant.name ?? participant.id) : 'Choose profile'}
							</span>
						</Menu.ItemText>
					</Menu.Item>
					<Menu.OptionItem
						type="checkbox"
						value="toggle_auto_open_read_files"
						checked={uiPreferences.autoOpenReadFiles}
						onCheckedChange={(checked) => uiPreferences.setAutoOpenReadFiles(checked)}
					>
						<Menu.ItemText>Show read files</Menu.ItemText>
						<Menu.ItemIndicator class="ml-auto hidden data-[state=checked]:block">
							<span aria-hidden="true">✓</span>
						</Menu.ItemIndicator>
					</Menu.OptionItem>
				</Menu.ItemGroup>
				<Menu.Separator />
				<Menu.ItemGroup>
					<Menu.ItemGroupLabel>Campaign</Menu.ItemGroupLabel>
					<Menu.Item value="reset">
						<Menu.ItemText>Reset</Menu.ItemText>
					</Menu.Item>
					<Menu.Item value="load_plan">
						<Menu.ItemText>Load Plan</Menu.ItemText>
					</Menu.Item>
					<Menu onSelect={onMenuClick} positioning={{ placement: 'right-start', gutter: 4 }}>
						<Menu.TriggerItem value="save"
							>Save <span class="ml-auto" aria-hidden="true">›</span></Menu.TriggerItem
						>
						<Portal>
							<Menu.Positioner class="z-[111]">
								<Menu.Content class="z-[111]" aria-label="Save">
									<Menu.Item value="save_plan">
										<Menu.ItemText
											>Plan <span class="block text-xs opacity-75"
												>Reuse the steps in another run</span
											></Menu.ItemText
										>
									</Menu.Item>
									<Menu.Item value="save_flow">
										<Menu.ItemText
											>Execution history (JSON) <span class="block text-xs opacity-75"
												>Raw commands and output. May contain secrets.</span
											></Menu.ItemText
										>
									</Menu.Item>
									<Menu.Item value="attack_flow">
										<Menu.ItemText
											>MITRE Attack Flow <span class="block text-xs opacity-75"
												>Export a STIX campaign report</span
											></Menu.ItemText
										>
									</Menu.Item>
								</Menu.Content>
							</Menu.Positioner>
						</Portal>
					</Menu>
				</Menu.ItemGroup>
			</Menu.Content>
		</Menu.Positioner>
	</Portal>
</Menu>

<Dialog open={showPlanPicker} onOpenChange={(e) => (showPlanPicker = e.open)}>
	<Portal>
		<Dialog.Backdrop class="bg-surface-50-950/50 fixed inset-0 z-50" />
		<Dialog.Positioner class="fixed inset-0 z-50 flex items-center justify-center">
			<Dialog.Content class="card bg-surface-100-900 w-full max-w-2xl space-y-2 p-4 shadow-xl">
				<PlanPickerModal
					{plans}
					loading={plansLoading}
					onLoad={loadPlan}
					onClose={() => (showPlanPicker = false)}
				/>
			</Dialog.Content>
		</Dialog.Positioner>
	</Portal>
</Dialog>

<Dialog open={showAttackFlow} onOpenChange={(e) => (showAttackFlow = e.open)}>
	<Portal>
		<Dialog.Backdrop class="bg-surface-50-950/50 fixed inset-0 z-50" />
		<Dialog.Positioner class="fixed inset-0 z-50 flex items-center justify-center">
			<Dialog.Content class="card bg-surface-100-900 w-full max-w-sm space-y-4 p-5 shadow-xl">
				<Dialog.Title class="text-lg font-semibold">Save MITRE Attack Flow</Dialog.Title>
				<p class="text-sm">Export completed attempts, including failures, as a STIX 2.1 report.</p>
				<label class="flex items-center gap-2">
					<input type="checkbox" bind:checked={omitCommands} disabled={attackFlowSaving} />
					Omit commands, arguments and routes
				</label>
				<p class="text-sm" aria-live="polite">
					{#if omitCommands}
						This file still identifies assets, namespaces, timestamps, TTPs and procedures. Review
						before sharing.
					{:else}
						Includes asset names, namespaces, sanitized commands, selected arguments and dispatch
						routes. Review before sharing.
					{/if}
				</p>
				<div class="flex justify-end gap-2">
					<button class="btn preset-tonal" onclick={() => (showAttackFlow = false)}>Cancel</button>
					<button
						class="btn preset-filled-primary-500"
						disabled={attackFlowSaving}
						onclick={saveAttackFlow}>{attackFlowSaving ? 'Saving…' : 'Save JSON'}</button
					>
				</div>
			</Dialog.Content>
		</Dialog.Positioner>
	</Portal>
</Dialog>

<Dialog open={showSavePlan} onOpenChange={(e) => (showSavePlan = e.open)}>
	<Portal>
		<Dialog.Backdrop class="bg-surface-50-950/50 fixed inset-0 z-50" />
		<Dialog.Positioner class="fixed inset-0 z-50 flex items-center justify-center">
			<Dialog.Content class="card bg-surface-100-900 w-full max-w-sm space-y-4 p-5 shadow-xl">
				<form
					class="space-y-4"
					onsubmit={(event) => {
						event.preventDefault();
						savePlan();
					}}
				>
					<div>
						<h2 class="text-lg font-semibold">Save Plan</h2>
						<p class="text-surface-500 text-sm">Actions will be saved in execution order.</p>
					</div>
					<label class="block space-y-1">
						<span class="text-sm font-medium">Plan name</span>
						<input
							class="input w-full"
							type="text"
							bind:this={planNameInput}
							value={planName}
							oninput={(event) => {
								planName = event.currentTarget.value;
								if (!planFileNameOverridden) planFileName = planFilename(planName);
							}}
							placeholder="My assessment plan"
							required
						/>
					</label>
					<label class="block space-y-1">
						<span class="text-sm font-medium">Filename</span>
						<input
							class="input w-full"
							type="text"
							value={planFileName}
							oninput={(event) => {
								planFileName = event.currentTarget.value;
								planFileNameOverridden = true;
							}}
							required
						/>
					</label>
					<label class="block space-y-1">
						<span class="text-sm font-medium">Description</span>
						<textarea class="textarea w-full" rows="3" bind:value={planDescription}></textarea>
					</label>
					<label class="flex items-center gap-2 text-sm">
						<input class="checkbox" type="checkbox" bind:checked={planIncludeFailed} />
						<span>Include failed actions</span>
					</label>
					<div class="flex justify-end gap-2">
						<button class="btn preset-tonal" type="button" onclick={() => (showSavePlan = false)}
							>Cancel</button
						>
						<button
							class="btn preset-filled-primary-500"
							type="submit"
							disabled={!planName.trim() || !planFileName.trim() || planSaving}
						>
							{planSaving ? 'Saving…' : 'Save'}
						</button>
					</div>
				</form>
			</Dialog.Content>
		</Dialog.Positioner>
	</Portal>
</Dialog>

<Dialog open={showProfiles} onOpenChange={(e) => (showProfiles = e.open)}>
	<Portal>
		<Dialog.Backdrop class="bg-surface-50-950/50 fixed inset-0 z-50" />
		<Dialog.Positioner class="fixed inset-0 z-50 flex items-center justify-center">
			<Dialog.Content class="card bg-surface-100-900 w-full max-w-sm space-y-4 p-5 shadow-xl">
				<h2 class="text-lg font-semibold">Participant profile</h2>
				<p class="text-surface-500 text-sm">Attribution only, not authentication.</p>
				{#if profileError}<p role="alert" class="text-error-500">{profileError}</p>{/if}
				{#if profilesLoading}<p>Loading profiles…</p>{/if}
				<div class="max-h-56 space-y-1 overflow-y-auto">
					<button
						class="btn preset-tonal w-full"
						disabled={profilesLoading}
						onclick={() => chooseProfile(undefined)}>Unidentified</button
					>
					{#each profiles as profile (profile.id)}
						<button
							class="btn preset-tonal w-full justify-start"
							title={profile.id}
							disabled={profilesLoading}
							onclick={() => chooseProfile(profile)}
						>
							<Icon icon={profile.kind === 'human' ? 'mdi:account-outline' : 'mdi:robot-outline'} />
							<span class="min-w-0 text-left"
								><span class="block truncate">{profile.name ?? profile.id}</span><span
									class="block text-xs opacity-60">{profile.id}</span
								></span
							>
							{#if participant?.id === profile.id}<span class="ml-auto" aria-label="Selected"
									>✓</span
								>{/if}
						</button>
					{/each}
				</div>
				<form
					class="space-y-3"
					onsubmit={(event) => {
						event.preventDefault();
						void saveProfile();
					}}
				>
					<h3 class="font-medium">Create profile</h3>
					<label class="block space-y-1"
						><span class="text-sm">Name</span><input
							class="input w-full"
							bind:value={profileName}
							required
						/></label
					>
					<label class="block space-y-1"
						><span class="text-sm">Kind</span><select class="select w-full" bind:value={profileKind}
							><option value="human">Human</option><option value="agent">Agent</option></select
						></label
					>
					<div class="flex justify-end gap-2">
						<button type="button" class="btn preset-tonal" onclick={() => (showProfiles = false)}
							>Close</button
						>
						<button
							type="submit"
							class="btn preset-filled-primary-500"
							disabled={profilesLoading || profileSaving || !profileName.trim()}
							>{profileSaving ? 'Creating…' : 'Create and select'}</button
						>
					</div>
				</form>
			</Dialog.Content>
		</Dialog.Positioner>
	</Portal>
</Dialog>
