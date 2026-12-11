<script lang="ts">
	import Armory from './components/armory.svelte';
	import type { AttackStep, Edge, Node, TTP, ScoredCandidate } from '#lib/api/index.js';
	import Icon from '@iconify/svelte';
	import Graph from './components/graph.svelte';
	import { Dialog, Portal } from '@skeletonlabs/skeleton-svelte';
	import ActionParamsModal from '#lib/modals/ActionParamsModal.svelte';
	import FileViewerModal from '#lib/modals/FileViewerModal.svelte';
	import { onMount, onDestroy } from 'svelte';
	import { toaster } from '#lib/components/toaster.js';
	import { timeline, timelineResultDetail } from '#lib/stores/timelineStore.svelte.js';
	import { uiPreferences } from '#lib/stores/uiPreferences.svelte.js';
	import OperationTimeline from '#lib/components/OperationTimeline.svelte';
	import AttackStepDrawer from '#lib/components/AttackStepDrawer.svelte';
	import EntityInfo from './components/entityInfo.svelte';
	import { getCampaignState } from '#lib/components/CampaignState.svelte.js';
	import { ExecuteAction, getRanAPI } from '#lib/ran_api.js';
	import { browser } from '$app/env';
	import { getBrowserParticipant, initializeParticipants } from '#lib/participant.js';
	import { WORKLOAD_KINDS } from './components/workload_compounds';

	const campaignState = getCampaignState();

	const ranAPI = getRanAPI();

	let selectedObjectId: string = $state('');
	let selectedObject: Node | Edge | undefined = $state();
	const selectedEntity = $derived(
		selectedObject && 'entity' in selectedObject ? selectedObject : undefined
	);
	const selectedEdge = $derived(
		selectedObject && 'sourceId' in selectedObject ? selectedObject : undefined
	);
	const selectedSessionEdge = $derived(sessionEdge(selectedObject));
	const sessionEdgeAction = $derived.by(() => {
		if (!selectedSessionEdge) return undefined;
		const killSession = campaignState.getTtpById('kill-session');
		if (!killSession || !selectedSessionEdge.broken) return killSession;
		return {
			...killSession,
			name: 'Remove Broken Session',
			description: 'Remove this stale execution channel from the campaign graph.',
			requires: {}
		};
	});
	let ttpArgContext: Record<string, any> = $state({});
	let showParamModal: boolean = $state(false);
	let activeGlobalConditions: object = {};
	let selectedTTP: TTP | undefined = $state();
	let actionTargetId: string = $state('');
	let podChooserOpen = $state(false);
	let eligibleActionPods: Node[] = $state([]);
	let pendingActionArgs: Record<string, any> = $state({});
	let focusArmorySearch: () => void = $state(() => {});
	let sessionKillEdge: Edge | undefined = $state();
	let sessionKillConfirmationOpen = $state(false);

	let showFileViewer: boolean = $state(false);
	let fileViewerPath: string = $state('');
	let fileViewerContent: string = $state('');
	let selectedAttackStep: AttackStep | null = $state(null);
	let actionDetailsRequestId = 0;
	const pageEventUnsubscribers: Array<() => void> = [];

	// Armory resize and collapse state
	const ARMORY_WIDTH_KEY = '_armoryWidth';
	const ARMORY_COLLAPSED_KEY = '_armoryCollapsed';
	let armoryWidth = $state(300); // default width
	let armoryCollapsed = $state(false);
	let isResizing = $state(false);
	let rafId: number | null = null;

	// EntityInfo resize state
	const ENTITYINFO_WIDTH_KEY = '_entityInfoWidth';
	const ENTITYINFO_HEIGHT_KEY = '_entityInfoHeight';
	const MIN_ENTITYINFO_WIDTH = 200;
	const MAX_ENTITYINFO_WIDTH = 800;
	const MIN_ENTITYINFO_HEIGHT = 100;
	const MAX_ENTITYINFO_HEIGHT = 1000;
	const DEFAULT_ENTITYINFO_WIDTH = 300;
	const DEFAULT_ENTITYINFO_HEIGHT = 400;
	let entityInfoWidth = $state(DEFAULT_ENTITYINFO_WIDTH);
	let entityInfoHeight = $state(DEFAULT_ENTITYINFO_HEIGHT);
	let hasManuallyResizedEntityInfo = $state(false);
	let isResizingEntityInfo = $state(false);
	let entityInfoRafId: number | null = null;
	let entityInfoContainer: HTMLDivElement | undefined = $state();

	function resolveEntityName(id: string, eventNames?: ReadonlyMap<string, string>): string {
		return eventNames?.get(id) ?? campaignState.getEntityById(id)?.name ?? id;
	}

	// Get responsive default armory width based on screen size
	function getResponsiveDefaultWidth(): number {
		if (!browser) return 300;
		const width = window.innerWidth;
		if (width < 768) return 250; // mobile
		if (width < 1024) return 280; // tablet
		if (width < 1440) return 300; // small desktop
		return 350; // large desktop
	}

	// Get responsive min/max constraints based on screen size
	function getResponsiveConstraints(): { min: number; max: number } {
		if (!browser) return { min: 200, max: 600 };
		const width = window.innerWidth;
		if (width < 768) return { min: 200, max: 400 }; // mobile
		if (width < 1024) return { min: 250, max: 500 }; // tablet
		return { min: 250, max: 650 }; // desktop
	}

	function loadArmoryPreferences() {
		if (!browser) return;
		try {
			const savedWidth = sessionStorage.getItem(ARMORY_WIDTH_KEY);
			const savedCollapsed = sessionStorage.getItem(ARMORY_COLLAPSED_KEY);

			const { min, max } = getResponsiveConstraints();
			const defaultWidth = getResponsiveDefaultWidth();

			if (savedWidth) {
				armoryWidth = Math.max(min, Math.min(max, parseInt(savedWidth)));
			} else {
				armoryWidth = defaultWidth;
			}

			if (savedCollapsed) armoryCollapsed = savedCollapsed === 'true';
		} catch (e) {
			console.warn('Failed to load armory preferences:', e);
		}
	}

	function saveArmoryPreferences() {
		if (!browser) return;
		try {
			sessionStorage.setItem(ARMORY_WIDTH_KEY, armoryWidth.toString());
			sessionStorage.setItem(ARMORY_COLLAPSED_KEY, armoryCollapsed.toString());
		} catch (e) {
			console.warn('Failed to save armory preferences:', e);
		}
	}

	function loadEntityInfoPreferences() {
		if (!browser) return;
		try {
			const savedWidth = sessionStorage.getItem(ENTITYINFO_WIDTH_KEY);
			const savedHeight = sessionStorage.getItem(ENTITYINFO_HEIGHT_KEY);

			if (savedWidth && savedHeight) {
				// Only load and apply saved dimensions if both exist (indicating user manually resized)
				entityInfoWidth = Math.max(
					MIN_ENTITYINFO_WIDTH,
					Math.min(MAX_ENTITYINFO_WIDTH, parseInt(savedWidth))
				);
				entityInfoHeight = Math.max(
					MIN_ENTITYINFO_HEIGHT,
					Math.min(MAX_ENTITYINFO_HEIGHT, parseInt(savedHeight))
				);
				hasManuallyResizedEntityInfo = true;
			}
		} catch (e) {
			console.warn('Failed to load entityInfo preferences:', e);
		}
	}

	function saveEntityInfoPreferences() {
		if (!browser) return;
		try {
			sessionStorage.setItem(ENTITYINFO_WIDTH_KEY, entityInfoWidth.toString());
			sessionStorage.setItem(ENTITYINFO_HEIGHT_KEY, entityInfoHeight.toString());
		} catch (e) {
			console.warn('Failed to save entityInfo preferences:', e);
		}
	}

	function startResize(e: MouseEvent) {
		isResizing = true;
		e.preventDefault();
		// Prevent text selection during drag
		document.body.style.userSelect = 'none';
		document.body.style.cursor = 'col-resize';
	}

	function onArmoryResizeKeydown(event: KeyboardEvent) {
		const step = event.shiftKey ? 48 : 16;
		const { min, max } = getResponsiveConstraints();

		if (event.key === 'ArrowLeft') {
			armoryWidth = Math.max(min, armoryWidth - step);
		} else if (event.key === 'ArrowRight') {
			armoryWidth = Math.min(max, armoryWidth + step);
		} else {
			return;
		}

		event.preventDefault();
		saveArmoryPreferences();
	}

	function handleMouseMove(e: MouseEvent) {
		if (!isResizing) return;

		// Cancel any pending animation frame
		if (rafId !== null) {
			cancelAnimationFrame(rafId);
		}

		// Use requestAnimationFrame for smooth updates
		rafId = requestAnimationFrame(() => {
			const { min, max } = getResponsiveConstraints();
			const newWidth = Math.max(min, Math.min(max, e.clientX));
			armoryWidth = newWidth;
			rafId = null;
		});
	}

	function stopResize() {
		if (isResizing) {
			isResizing = false;
			// Restore default cursor and text selection
			document.body.style.userSelect = '';
			document.body.style.cursor = '';
			// Cancel any pending animation frame
			if (rafId !== null) {
				cancelAnimationFrame(rafId);
				rafId = null;
			}
			saveArmoryPreferences();
		}
	}

	function toggleArmoryCollapse() {
		armoryCollapsed = !armoryCollapsed;
		saveArmoryPreferences();
	}

	function startResizeEntityInfo(e: MouseEvent) {
		// Measure current dimensions before switching to fixed sizing
		if (entityInfoContainer && !hasManuallyResizedEntityInfo) {
			entityInfoWidth = entityInfoContainer.offsetWidth;
			entityInfoHeight = entityInfoContainer.offsetHeight;
		}
		isResizingEntityInfo = true;
		hasManuallyResizedEntityInfo = true;
		e.preventDefault();
		e.stopPropagation();
		document.body.style.userSelect = 'none';
		document.body.style.cursor = 'nwse-resize';
	}

	function handleMouseMoveEntityInfo(e: MouseEvent) {
		if (!isResizingEntityInfo) return;

		if (entityInfoRafId !== null) {
			cancelAnimationFrame(entityInfoRafId);
		}

		entityInfoRafId = requestAnimationFrame(() => {
			// EntityInfo is anchored at top-right with: top-2 (8px) + navbar (60px) = 68px from top, right-2 (8px) from right
			// Calculate width from mouse X to right edge (minus the 8px offset)
			const rightEdge = window.innerWidth - 8;
			const newWidth = Math.max(
				MIN_ENTITYINFO_WIDTH,
				Math.min(MAX_ENTITYINFO_WIDTH, rightEdge - e.clientX)
			);

			// Calculate height from top anchor (68px) to mouse Y
			const topOffset = 68; // navbar (60px) + top-2 (8px)
			const newHeight = Math.max(
				MIN_ENTITYINFO_HEIGHT,
				Math.min(MAX_ENTITYINFO_HEIGHT, e.clientY - topOffset)
			);

			entityInfoWidth = newWidth;
			entityInfoHeight = newHeight;
			entityInfoRafId = null;
		});
	}

	function stopResizeEntityInfo() {
		if (isResizingEntityInfo) {
			isResizingEntityInfo = false;
			document.body.style.userSelect = '';
			document.body.style.cursor = '';
			if (entityInfoRafId !== null) {
				cancelAnimationFrame(entityInfoRafId);
				entityInfoRafId = null;
			}
			saveEntityInfoPreferences();
		}
	}

	function handleWindowResize() {
		if (armoryCollapsed || isResizing) return;
		// Adjust armory width to stay within responsive constraints
		const { min, max } = getResponsiveConstraints();
		if (armoryWidth < min) armoryWidth = min;
		if (armoryWidth > max) armoryWidth = max;
	}

	$effect(() => {
		loadArmoryPreferences();
		loadEntityInfoPreferences();
	});

	$effect(() => {
		let _ = campaignState.campaignId;
		// reset the page/graph state when the campaign resets
		selectedObjectId = '';
		selectedObject = undefined;
		selectedAttackStep = null;
		actionDetailsRequestId++;
	});

	// Reset entity info to content-fit when a new node is selected
	$effect(() => {
		if (selectedObjectId !== '') {
			hasManuallyResizedEntityInfo = false;
		}
	});

	function childPods(workloadId: string): Node[] {
		return campaignState.graph.nodes.filter(
			(node) => node.kind === 'Pod' && node.parent === workloadId
		);
	}

	async function sendAction(ttp: TTP, args: Record<string, any> = {}) {
		const selectedKind = campaignState.graph.nodes.find(
			(node) => node.id === selectedObjectId
		)?.kind;
		if (selectedKind && WORKLOAD_KINDS.has(selectedKind)) {
			const pods = childPods(selectedObjectId);
			const applicability = await Promise.all(
				pods.map(async (pod) => ({
					pod,
					applicableTtps: await campaignState.api.GetApplicableTTPs(pod.id)
				}))
			);

			const eligible = applicability
				.filter(({ applicableTtps }) => applicableTtps.some((candidate) => candidate.id === ttp.id))
				.map(({ pod }) => pod);

			if (eligible.length === 0) {
				toaster.create({
					title: 'No eligible pods',
					description: `${ttp.name} is no longer applicable to a pod in this workload.`,
					type: 'error'
				});
				return;
			}
			if (eligible.length > 1) {
				selectedTTP = ttp;
				pendingActionArgs = args;
				eligibleActionPods = eligible;
				podChooserOpen = true;
				return;
			}
			beginAction(ttp, args, eligible[0].id);
			return;
		}

		beginAction(ttp, args, selectedObjectId);
	}

	async function sendArmoryAction(ttp: TTP) {
		if (selectedSessionEdge && ttp.id === 'kill-session') {
			requestSessionKill(selectedSessionEdge);
			return;
		}
		await sendAction(ttp);
	}

	async function beginAction(ttp: TTP, args: Record<string, any>, targetId: string) {
		selectedTTP = ttp;
		actionTargetId = targetId;
		ttpArgContext = { ...args, ...activeGlobalConditions };
		if ((ttp.params?.length ?? 0) > 0) {
			showParamModal = true;
		} else if ((ttp.procedures?.length ?? 0) > 1) {
			showParamModal = true;
		} else {
			await executeActionNow(ttp, actionTargetId, {});
		}
	}

	async function executeActionNow(ttp: TTP, targetId: string, args: Record<string, string>) {
		const targetName = campaignState.getEntityById(targetId)?.name ?? targetId;
		const dispatchedAt = new Date();
		try {
			await initializeParticipants();
			const participant = getBrowserParticipant();
			const result = await ExecuteAction({
				actionId: ttp.id,
				targetId,
				args,
				executionTimeoutSeconds: 60
			});
			const cmdId = (result as any)?.cmdId ?? crypto.randomUUID();
			timeline.addTtpAction({
				id: cmdId,
				ttpId: ttp.id,
				ttpName: ttp.name,
				ttpTitle: ttp.title,
				args,
				targetId,
				targetName,
				status: 'pending',
				timestamp: dispatchedAt,
				participant
			});
		} catch (err) {
			handleError(err);
		}
	}

	function requestSessionKill(edge: Edge) {
		if (!isSessionEdge(edge)) return;
		sessionKillEdge = edge;
		sessionKillConfirmationOpen = true;
	}

	function sessionEdge(object: Node | Edge | undefined): Edge | undefined {
		if (
			object?.name === 'c2.session' &&
			'sourceId' in object &&
			typeof object.sessionId === 'string'
		) {
			return object;
		}
		return undefined;
	}

	function isSessionEdge(edge: Edge): boolean {
		return edge.name === 'c2.session' && typeof edge.sessionId === 'string';
	}

	async function confirmSessionKill() {
		const edge = sessionKillEdge;
		sessionKillConfirmationOpen = false;
		sessionKillEdge = undefined;
		if (!edge?.sessionId) return;

		const ttp = campaignState.getTtpById('kill-session');
		if (!ttp) {
			handleError(new Error('Kill Session action is not available in the armory.'));
			return;
		}
		await executeActionNow(
			edge.broken
				? {
						...ttp,
						name: 'Remove Broken Session',
						description: 'Remove this stale execution channel from the campaign graph.',
						requires: {}
					}
				: ttp,
			edge.sourceId,
			{ SessionID: edge.sessionId }
		);
	}

	function chooseActionPod(podId: string) {
		podChooserOpen = false;
		if (selectedTTP) beginAction(selectedTTP, pendingActionArgs, podId);
	}

	// Execute a recommendation against its own target. Selects that target, then
	// reuses the standard action flow (param modal for parameterized TTPs,
	// direct execution otherwise).
	function runRecommendation(rec: ScoredCandidate) {
		const ttp = campaignState.getTtpById(rec.ttp_id);
		if (!ttp) {
			handleError(new Error(`Unknown TTP: ${rec.ttp_id}`));
			return;
		}
		selectedObjectId = rec.target_id;
		sendAction(ttp);
	}

	function closeModal() {
		showParamModal = false;
	}
	function handleKeyPress(event: KeyboardEvent) {
		// Only trigger if not typing in an input/textarea
		if (event.target instanceof HTMLInputElement || event.target instanceof HTMLTextAreaElement) {
			return;
		}

		if (event.key === 'a') {
			event.preventDefault();
			focusArmorySearch();
		}
	}

	onMount(() => {
		if (browser) {
			window.addEventListener('keydown', handleKeyPress);
			window.addEventListener('mousemove', handleMouseMove);
			window.addEventListener('mouseup', stopResize);
			window.addEventListener('resize', handleWindowResize);

			// EntityInfo resize listeners
			window.addEventListener('mousemove', handleMouseMoveEntityInfo);
			window.addEventListener('mouseup', stopResizeEntityInfo);
		}

		const campaignReady = campaignState.init();

		// TODO: check if this alert handle is still useful
		pageEventUnsubscribers.push(
			campaignState.api.on('alert', (alert) => {
				console.log('Store Alert ', alert);
			})
		);

		pageEventUnsubscribers.push(
			ranAPI.on('ttp-executed', (data) => {
				const cmdId = data.cmdId;
				const targetId = data.targetId;
				const execSystemId = data.execSystemId;
				const differsFromTarget = execSystemId && execSystemId !== targetId;
				// Resolves the pending entry for UI-initiated actions, or creates the
				// entry outright for actions driven via MCP / autonomous plans.
				timeline.recordExecutedTtp({
					id: cmdId,
					ttpId: data.actionId,
					ttpName: data.ttp.name,
					ttpTitle: data.ttp.title,
					args: data.args,
					targetId,
					targetName: campaignState.getEntityById(targetId)?.name ?? targetId,
					execSystemId: differsFromTarget ? execSystemId : undefined,
					execSystemName: differsFromTarget
						? (campaignState.getEntityById(execSystemId)?.name ?? execSystemId)
						: undefined,
					status: data.partial ? 'partial' : data.success ? 'success' : 'failed',
					failReason: data.success ? undefined : data.failReason,
					detail: timelineResultDetail(data.actionId, data.success, data.results),
					timestamp: data.startedAtMs != null ? new Date(data.startedAtMs) : new Date(),
					participant: data.participant,
					cleanup: data.isCleanup
				});

				if (
					uiPreferences.autoOpenReadFiles &&
					data.success &&
					data.actionId === 'read-file' &&
					data.args?.PATH
				) {
					ranAPI
						.GetFileContent(data.args.PATH)
						.then((file) => {
							fileViewerPath = file.path ?? data.args.PATH;
							fileViewerContent = file.content ?? '';
							showFileViewer = true;
						})
						.catch(() => {});
				}
			})
		);

		// Facts arrive as one batch. This deliberately shares the `facts-changed`
		// event with the graph refresh: a large PodList must not enqueue an SSE
		// message and handler invocation for every discovered entity.
		pageEventUnsubscribers.push(
			ranAPI.on('facts-changed', (data) => {
				const eventNames = new Map(data.newEntities.map((entity) => [entity.id, entity.name]));
				for (const entity of data.newEntities) {
					timeline.addEntityEvent({
						kind: entity.category ?? 'discovery',
						outcome: entity.outcome ?? 'observed',
						id: entity.id,
						entityId: entity.id,
						entityName: entity.name,
						entityKind: entity.kind,
						cmdId: data.cmdId,
						timestamp: new Date()
					});
				}
				for (const relation of data.newRelations) {
					timeline.addRelationEvent({
						kind: 'relation',
						id: `relation:${data.cmdId}:${relation.name}:${relation.source_id}:${relation.target_id}`,
						relationName: relation.name,
						sourceId: relation.source_id,
						sourceName: resolveEntityName(relation.source_id, eventNames),
						targetId: relation.target_id,
						targetName: resolveEntityName(relation.target_id, eventNames),
						isExecChannel: relation.is_exec_channel,
						cmdId: data.cmdId,
						timestamp: new Date()
					});
				}
			})
		);

		// A session dying or coming back is not an entity fact - the host does not
		// change - so it arrives on its own event and gets its own timeline row.
		// `facts-changed` rides alongside it and refreshes the graph, which is
		// what restyles the edge.
		pageEventUnsubscribers.push(
			ranAPI.on('session-changed', (data) => {
				timeline.addSessionEvent({
					lost: data.state === 'lost',
					backendId: data.backendId,
					entityId: data.entityId,
					entityName: data.entityName,
					timestamp: new Date()
				});
			})
		);

		// Show actions as in-progress the moment they're dispatched - by this UI, an
		// autonomous plan, MCP, or the CLI - rather than only once they complete.
		// addTtpAction is idempotent: a UI-initiated action already has a pending
		// entry, so this enriches it; an externally-driven one creates a fresh one.
		pageEventUnsubscribers.push(
			ranAPI.on('ttp-dispatched', (data) => {
				const cmdId = data.cmdId;
				const targetId = data.targetId;
				const execSystemId = data.execSystemId;
				const differsFromTarget = execSystemId && execSystemId !== targetId;
				timeline.addTtpAction({
					id: cmdId,
					ttpId: data.ttp.id,
					ttpName: data.ttp.name,
					ttpTitle: data.ttp.title,
					args: data.args,
					targetId,
					targetName: campaignState.getEntityById(targetId)?.name ?? targetId,
					execSystemId: differsFromTarget ? execSystemId : undefined,
					execSystemName: differsFromTarget
						? (campaignState.getEntityById(execSystemId)?.name ?? execSystemId)
						: undefined,
					status: 'pending',
					timestamp: data.startedAtMs != null ? new Date(data.startedAtMs) : new Date(),
					participant: data.participant,
					cleanup: data.isCleanup
				});
			})
		);

		// Seed the timeline from the campaign's existing state so a session attached
		// to an already-running campaign isn't blank: completed actions from the
		// execution log, then any in-flight (Ongoing) steps as pending on top. The
		// id-index dedup makes this safe alongside the live handlers above.
		void campaignReady
			.then(() => ranAPI.GetExecutionRecords())
			.then((records) => {
				timeline.backfill(
					records.map((r) => {
						const differsFromTarget = r.exec_system_id && r.exec_system_id !== r.target_id;
						return {
							id: r.id,
							ttpId: r.ttp_id,
							ttpName: r.ttp_name || r.ttp_id || r.id,
							ttpTitle: campaignState.getTtpById(r.ttp_id)?.title,
							args: r.args,
							targetId: r.target_id,
							targetName: campaignState.getEntityById(r.target_id)?.name ?? r.target_id,
							execSystemId: differsFromTarget ? r.exec_system_id : undefined,
							execSystemName: differsFromTarget
								? (campaignState.getEntityById(r.exec_system_id)?.name ?? r.exec_system_id)
								: undefined,
							success: r.success,
							partial: r.partial,
							failReason: r.fail_reason,
							detail: timelineResultDetail(r.ttp_id, r.success, r.results),
							timestampMs: r.completed_at_ms || r.started_at_ms,
							startedAtMs: r.started_at_ms,
							participant: r.participant,
							cleanup: r.is_cleanup,
							effects: [
								...r.discovered_entities.map((entity) => ({
									// Both fields come from the backend rather than being
									// re-derived from `kind` here because live and replayed
									// timelines must make the same epistemic claim.
									kind: entity.category ?? ('discovery' as const),
									outcome: entity.outcome ?? ('observed' as const),
									id: entity.id,
									entityId: entity.id,
									entityName: entity.name,
									entityKind: entity.kind
								})),
								...(r.discovered_relations ?? []).map((relation) => ({
									kind: 'relation' as const,
									id: `relation:${r.id}:${relation.name}:${relation.source_id}:${relation.target_id}`,
									relationName: relation.name,
									sourceId: relation.source_id,
									sourceName:
										campaignState.getEntityById(relation.source_id)?.name ?? relation.source_id,
									targetId: relation.target_id,
									targetName:
										campaignState.getEntityById(relation.target_id)?.name ?? relation.target_id,
									isExecChannel: relation.is_exec_channel
								}))
							]
						};
					})
				);
			})
			.then(() => {
				ranAPI
					.GetFlow()
					.then((flow) => {
						timeline.backfillPending(
							flow.steps
								.filter((s) => s.status === 'Ongoing')
								.map((s) => {
									const differsFromTarget = s.executedOn && s.executedOn !== s.targetId;
									return {
										id: s.id,
										ttpId: s.TTP.id,
										ttpName: s.TTP.name || s.TTP.id || s.id,
										ttpTitle: campaignState.getTtpById(s.TTP.id)?.title,
										args: s.args,
										targetId: s.targetId,
										targetName: campaignState.getEntityById(s.targetId)?.name ?? s.targetId,
										execSystemId: differsFromTarget ? s.executedOn : undefined,
										execSystemName: differsFromTarget
											? (campaignState.getEntityById(s.executedOn)?.name ?? s.executedOn)
											: undefined,
										timestampMs: s.startedAtMs ?? (Date.parse(s.startedAt) || 0),
										participant: s.participant,
										cleanup: s.isCleanup
									};
								})
						);
					})
					.catch((err) => console.error('Timeline pending backfill failed', err));
			})
			.catch((err) => console.error('Timeline backfill failed', err));
	});

	onDestroy(() => {
		for (const unsubscribe of pageEventUnsubscribers) unsubscribe();
		pageEventUnsubscribers.length = 0;
		if (browser) {
			window.removeEventListener('keydown', handleKeyPress);
			window.removeEventListener('mousemove', handleMouseMove);
			window.removeEventListener('mouseup', stopResize);
			window.removeEventListener('resize', handleWindowResize);

			// EntityInfo resize listeners
			window.removeEventListener('mousemove', handleMouseMoveEntityInfo);
			window.removeEventListener('mouseup', stopResizeEntityInfo);
		}
	});

	async function onExecuteTTP(
		ttpId: string,
		execSystemId: string,
		authIdentityId: string,
		procedureId: string,
		args: Record<string, string>,
		executionTimeoutSeconds: number
	) {
		const ttp = campaignState.getTtpById(ttpId);
		const targetName = campaignState.getEntityById(actionTargetId)?.name ?? actionTargetId;

		closeModal();
		const dispatchedAt = new Date();

		try {
			await initializeParticipants();
			const participant = getBrowserParticipant();
			const result = await ExecuteAction({
				actionId: ttpId,
				execSystemId,
				authIdentityId: authIdentityId || undefined,
				targetId: actionTargetId,
				procedureId,
				args,
				executionTimeoutSeconds
			});
			const cmdId = (result as any)?.cmdId ?? crypto.randomUUID();
			const differsFromTarget = execSystemId && execSystemId !== actionTargetId;
			timeline.addTtpAction({
				id: cmdId,
				ttpId,
				ttpName: ttp?.name ?? ttpId,
				ttpTitle: ttp?.title,
				args,
				targetId: actionTargetId,
				targetName,
				execSystemId: differsFromTarget ? execSystemId : undefined,
				execSystemName: differsFromTarget
					? (campaignState.getEntityById(execSystemId)?.name ?? execSystemId)
					: undefined,
				status: 'pending',
				timestamp: dispatchedAt,
				participant
			});
		} catch (err) {
			handleError(err);
		}
	}

	function handleError(e: unknown) {
		let description = 'Unknown error';
		if (e instanceof Error) {
			description = e.message;
		} else if (typeof e === 'string') {
			description = e;
		}

		console.error(e);

		toaster.create({
			title: 'Error',
			description,
			type: 'error'
		});
	}

	async function viewTimelineAction(commandId: string) {
		const requestId = ++actionDetailsRequestId;

		try {
			const flow = await ranAPI.GetFlow();
			if (requestId !== actionDetailsRequestId) return;

			const step = flow.steps.find((candidate) => candidate.id === commandId);
			if (!step) {
				throw new Error(`No flow step found for action ${commandId}`);
			}

			selectedAttackStep = step;
		} catch (error) {
			if (requestId !== actionDetailsRequestId) return;
			selectedAttackStep = null;
			const description = error instanceof Error ? error.message : 'Unknown error';
			toaster.create({
				title: 'Action details unavailable',
				description,
				type: 'error'
			});
		}
	}

	function closeAttackStepDrawer() {
		actionDetailsRequestId++;
		selectedAttackStep = null;
	}
</script>

<div class="relative flex h-[calc(100vh-35px)] gap-x-0">
	{#if campaignState.isReady()}
		<!-- Armory panel -->
		<div
			class="bg-surface-100-900 flex-shrink-0 {isResizing
				? ''
				: 'transition-[width] duration-300 ease-in-out'}"
			style="width: {armoryCollapsed ? '0px' : `${armoryWidth}px`}; overflow: hidden;"
		>
			<Armory
				class="h-full min-h-0 w-full"
				action={sendArmoryAction}
				{runRecommendation}
				targetId={selectedEdge ? '' : selectedObjectId}
				target={selectedEntity}
				edgeAction={sessionEdgeAction}
				bind:focusSearch={focusArmorySearch}
			/>
		</div>

		<!-- Resize handle -->
		{#if !armoryCollapsed}
			<div class="bg-surface-200-800 relative w-px shrink-0">
				<div
					class="group absolute top-0 -left-1 z-10 h-full w-2 cursor-col-resize"
					role="slider"
					aria-orientation="horizontal"
					aria-label="Resize armory panel"
					aria-valuemin={getResponsiveConstraints().min}
					aria-valuemax={getResponsiveConstraints().max}
					aria-valuenow={Math.round(armoryWidth)}
					tabindex="0"
					onmousedown={startResize}
					onkeydown={onArmoryResizeKeydown}
				>
					<div
						class="group-hover:bg-primary-500 absolute inset-y-0 left-1/2 w-0.5 -translate-x-1/2 bg-transparent transition-colors"
					></div>
				</div>
			</div>
		{/if}

		<!-- Collapse/Expand button -->
		<button
			class="bg-surface-200-800 hover:bg-surface-300-700 border-surface-400-600 absolute left-0 z-50 rounded-r-md border px-0.5 py-2 opacity-30 transition-all duration-200 hover:opacity-100"
			style="left: {armoryCollapsed ? '0' : `${armoryWidth}px`}; top: 0.5rem;"
			onclick={toggleArmoryCollapse}
			title={armoryCollapsed ? 'Expand armory' : 'Collapse armory'}
		>
			<Icon
				icon={armoryCollapsed ? 'mdi:chevron-right' : 'mdi:chevron-left'}
				width="16"
				class="text-surface-contrast-200-800"
			/>
		</button>

		<!-- Graph area with EntityInfo overlay and Action Log drawer -->
		<div class="flex min-h-0 min-w-0 flex-1 flex-col">
			<div class="relative min-h-0 flex-1">
				<Graph
					bind:selectedObjectId
					bind:selectedObject
					class="h-full"
					onSessionAction={requestSessionKill}
				/>

				{#if selectedObjectId !== '' && !selectedEdge}
					<svelte:boundary onerror={handleError}>
						<div
							bind:this={entityInfoContainer}
							class="absolute top-2 right-2 z-50 flex flex-col"
							class:max-w-[800px]={!hasManuallyResizedEntityInfo}
							class:max-h-[calc(100vh-80px)]={!hasManuallyResizedEntityInfo}
							style={hasManuallyResizedEntityInfo
								? `width: ${entityInfoWidth}px; height: ${entityInfoHeight}px;`
								: 'width: fit-content; height: fit-content;'}
						>
							<EntityInfo
								class={hasManuallyResizedEntityInfo ? 'flex-1 overflow-auto' : 'overflow-auto'}
								objectId={selectedObjectId}
								{sendAction}
								onclose={() => (selectedObjectId = '')}
							/>
							<!-- Resize handle at bottom-left corner -->
							<button
								class="absolute bottom-0 left-0 h-4 w-4 cursor-nwse-resize rounded-bl-lg bg-gradient-to-bl from-transparent from-50% to-current to-50% opacity-30 transition-opacity hover:opacity-100"
								onmousedown={startResizeEntityInfo}
								aria-label="Resize entity info panel"
							></button>
						</div>
					</svelte:boundary>
				{/if}
			</div>

			{#if timeline.open}
				<OperationTimeline
					entries={timeline.topEntries}
					onfocusentity={(id) => {
						selectedObjectId = id;
					}}
					ontogglegroup={(cmdId) => timeline.toggleGroup(cmdId)}
					onviewaction={viewTimelineAction}
				/>
			{/if}
		</div>

		<Dialog
			open={sessionKillConfirmationOpen}
			onOpenChange={(event) => {
				sessionKillConfirmationOpen = event.open;
				if (!event.open) sessionKillEdge = undefined;
			}}
		>
			<Portal>
				<Dialog.Backdrop class="bg-surface-50-950/50 fixed inset-0 z-[100]" />
				<Dialog.Positioner class="fixed inset-0 z-[100] flex items-center justify-center p-4">
					<Dialog.Content
						class="card bg-surface-100-900 border-surface-600 w-full max-w-md space-y-4 border p-4 shadow-xl"
					>
						<Dialog.Title class="font-semibold"
							>{sessionKillEdge?.broken ? 'Remove broken session?' : 'Kill session?'}</Dialog.Title
						>
						<Dialog.Description class="text-surface-500 text-sm">
							{#if sessionKillEdge?.broken}
								This removes the stale {sessionKillEdge.sessionId} execution channel. Facts already learned
								through it stay in the campaign.
							{:else}
								This closes {sessionKillEdge?.sessionId} and removes its live execution channel. Facts
								already learned through it stay in the campaign.
							{/if}
						</Dialog.Description>
						<div class="flex justify-end gap-2">
							<button
								class="btn preset-outlined-surface-200-800"
								onclick={() => (sessionKillConfirmationOpen = false)}>Cancel</button
							>

							<button class="btn preset-filled-error-500" onclick={confirmSessionKill}
								>{sessionKillEdge?.broken ? 'Remove session' : 'Kill session'}</button
							>
						</div>
					</Dialog.Content>
				</Dialog.Positioner>
			</Portal>
		</Dialog>

		<Dialog open={podChooserOpen} onOpenChange={(e) => (podChooserOpen = e.open)}>
			<Portal>
				<Dialog.Backdrop class="bg-surface-50-950/50 fixed inset-0 z-[100]" />
				<Dialog.Positioner class="fixed inset-0 z-[100] flex items-center justify-center">
					<Dialog.Content
						class="card bg-surface-100-900 border-surface-600 max-w-lg min-w-80 space-y-3 border p-4 shadow-xl"
					>
						<Dialog.Title class="font-semibold">Choose a pod</Dialog.Title>
						<Dialog.Description class="text-surface-500 text-sm">
							{selectedTTP?.name} is applicable to {eligibleActionPods.length} pods in this workload.
						</Dialog.Description>
						<div class="flex max-h-80 flex-col gap-2 overflow-auto">
							{#each eligibleActionPods as pod (pod.id)}
								<button
									class="btn preset-outlined-surface-200-800 justify-start"
									onclick={() => chooseActionPod(pod.id)}
								>
									<Icon icon="mdi:kubernetes" class="size-4" />
									<span class="truncate">{pod.name}</span>
								</button>
							{/each}
						</div>
					</Dialog.Content>
				</Dialog.Positioner>
			</Portal>
		</Dialog>

		<Dialog open={showParamModal} onOpenChange={(e) => (showParamModal = e.open)}>
			<Portal>
				<Dialog.Backdrop class="bg-surface-50-950/50 fixed inset-0 z-[100]" />
				<Dialog.Positioner class="fixed inset-0 z-[100] flex items-center justify-center p-4">
					<Dialog.Content
						class="card bg-surface-100-900 border-surface-600 flex min-w-0 flex-col space-y-2 border p-4 shadow-xl"
						style="width: 36rem; max-width: calc(100vw - 2rem); max-height: calc(100dvh - 2rem);"
					>
						{#if selectedTTP}
							<ActionParamsModal
								targetId={actionTargetId}
								argContext={ttpArgContext}
								ttp={selectedTTP!}
								onCancel={closeModal}
								onExecute={onExecuteTTP}
							/>
						{/if}
					</Dialog.Content>
				</Dialog.Positioner>
			</Portal>
		</Dialog>

		<Dialog open={showFileViewer} onOpenChange={(e) => (showFileViewer = e.open)}>
			<Portal>
				<Dialog.Backdrop class="bg-surface-50-950/50 fixed inset-0 z-50" />
				<Dialog.Positioner class="fixed inset-0 z-50 flex items-center justify-center">
					<Dialog.Content class="card bg-surface-100-900 w-full max-w-3xl space-y-2 p-4 shadow-xl">
						<FileViewerModal
							path={fileViewerPath}
							content={fileViewerContent}
							onClose={() => (showFileViewer = false)}
						/>
					</Dialog.Content>
				</Dialog.Positioner>
			</Portal>
		</Dialog>

		<AttackStepDrawer step={selectedAttackStep} onclose={closeAttackStepDrawer} />
	{:else}
		<div class="flex h-full w-full items-center justify-center">
			<div class="text-center">
				<Icon
					icon="game-icons:fishing-net"
					rotate={90}
					class="fill-token mx-auto h-64 w-64 -scale-x-100"
				/>
				<div class="text-surface-600-400 mt-4">Loading campaign...</div>
			</div>
		</div>
	{/if}
</div>
