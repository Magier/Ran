<script lang="ts">
	import { onMount, onDestroy, getContext, untrack } from 'svelte';
	import { browser } from '$app/env';
	import cytoscape from 'cytoscape';
	// @ts-expect-error - cytoscape-elk ships no type declarations
	import elk from 'cytoscape-elk';
	// @ts-expect-error - cytoscape-expand-collapse ships no type declarations
	import expandCollapse from 'cytoscape-expand-collapse';
	import { toaster } from '#lib/components/toaster.js';

	import {
		getGraphStyle,
		applyCompromisedStyle,
		getK8sCredentialIcon,
		getUnknownSystemIcon
	} from './graph_style';
	import {
		consolidateCollapsedEdges,
		restoreConsolidatedEdges,
		applyNamespaceFilters,
		applyEdgeTypeFilters,
		elementsForGraphLayout
	} from './graph_edges';
	import type { CyEdge } from './graph_edges';
	import { prepareCompounds, COLLAPSED_NODES } from './graph_compounds';
	import { graphMotion } from './graph_motion';
	import { reconcileGraph } from './graph_reconciliation';
	import type { CyNode, Pos, PosMap } from './graph_nodes';
	import {
		captureManualPosition,
		inheritAliasPositions,
		fixedPositionsForLayout,
		restoreManualPositions
	} from './graph_positions';
	import { createElkLayout, isValidPosition, DEFAULT_LAYOUT_PARAMS } from './elk_layout';
	import { placeNewNodes, resolveExpansion } from './graph_growth';
	import type { LayoutParams } from './elk_layout';
	import GraphLayoutPlayground from './GraphLayoutPlayground.svelte';
	import type { Node, Edge } from '#lib/api/index.js';
	import { getCampaignState } from '#lib/components/CampaignState.svelte.js';
	import GraphNodeSelector from './graph_node_selector.svelte';
	import GraphFilter from './graph_filter.svelte';
	import C2Badges from './c2_badges.svelte';

	import {
		clearAllNamespaceFilters,
		hiddenNamespaces as resolveHiddenNamespaces,
		parseNamespaceFilterOverrides,
		restoreConfiguredNamespaceFilters,
		toggleNamespaceOverride,
		type NamespaceFilterOverrides
	} from '#lib/namespace_filter.js';
	import { parseHiddenEdgeTypes, toggleHiddenEdgeType } from '#lib/edge_filter.js';
	// import { hierarchyLayout } from './hierachical_layout';
	// import 	{ K8sAttackGraphLayout } from './layout_claude';

	type GraphProps = {
		class?: string;
		selectedObjectId: string;
		selectedObject?: Node | Edge | undefined;
		onSessionAction?: (edge: Edge) => void;
	};

	let {
		class: className = '',
		selectedObjectId = $bindable(),
		selectedObject = $bindable(),
		onSessionAction
	}: GraphProps = $props();

	// The expand-collapse plugin API, handed from the mount to the update effect.
	let expandCollapseApi: cytoscape.ExpandCollapseApi | null = null;
	let nodes: CyNode[] = $state([]);
	let edges: CyEdge[] = $state([]);
	let searchOpen = $state(false);

	const FILTER_NS_KEY = '_namespaceFilterOverridesV2';
	const FILTER_EDGE_KEY = '_hiddenEdgeTypesV1';

	function loadNamespaceFilterOverrides(): NamespaceFilterOverrides {
		if (!browser) return restoreConfiguredNamespaceFilters();
		return parseNamespaceFilterOverrides(sessionStorage.getItem(FILTER_NS_KEY));
	}

	let namespaceFilterOverrides: NamespaceFilterOverrides = $state(loadNamespaceFilterOverrides());
	let hiddenEdgeTypes: Set<string> = $state(
		browser ? parseHiddenEdgeTypes(sessionStorage.getItem(FILTER_EDGE_KEY)) : new Set()
	);

	cytoscape.use(elk);
	if (typeof expandCollapse === 'function') {
		cytoscape.use(expandCollapse);
	} else if (expandCollapse?.default) {
		cytoscape.use(expandCollapse.default);
	}

	// cytoscape("layout", "hierarchyFlow", hierarchyLayout);
	// cytoscape('layout', 'claude', K8sAttackGraphLayout);

	let cy: cytoscape.Core = $state() as cytoscape.Core;
	let graphContainer: HTMLElement;
	let positions: PosMap = {};
	let manualPositions: PosMap = {};
	let zoom: number = 1;
	let pan: Pos = { x: 0, y: 0 };
	const campaignState = getCampaignState();
	// let positions: PosMap = $state({});
	const POS_KEY = 'nodePositions';
	const MANUAL_POS_KEY = '_manualNodePositionsV2';

	// Derive available namespaces (compound nodes that have children) from graph data
	const availableNamespaces = $derived.by(() => {
		const graph = campaignState.graph;
		if (!graph?.nodes) return [];
		const parentIds = new Set(graph.nodes.filter((n) => n.parent).map((n) => n.parent!));
		return [...new Set(graph.nodes.filter((n) => parentIds.has(n.id)).map((n) => n.name))];
	});
	const availableEdgeTypes = $derived.by(() => {
		const graph = campaignState.graph;
		if (!graph?.edges) return [];
		return [...new Set(graph.edges.map((edge) => edge.name))].sort();
	});
	const hiddenNamespaces = $derived(
		resolveHiddenNamespaces(
			availableNamespaces,
			campaignState.uiConfig.namespaces,
			namespaceFilterOverrides
		)
	);
	const hasNamespaceFilterOverrides = $derived(
		namespaceFilterOverrides.showAll || Object.keys(namespaceFilterOverrides.namespaces).length > 0
	);
	const PAN_KEY = '_pan';
	const ZOOM_KEY = '_zoom';
	// Versioned because workload compounds now default to collapsed even with one pod.
	const COLLAPSED_KEY = '_collapsedNodesV2';

	let motion: ReturnType<typeof graphMotion> | undefined;
	let previousNodeIds: Set<string> = new Set();
	let previousParents = new Map<string, string | undefined>();
	let previousWorkloadCompoundIds: Set<string> = new Set();
	let layoutPending = false;
	let layoutRetryVersion = $state(0);
	let graphResizeObserver: ResizeObserver | undefined;
	let layoutParams: LayoutParams = $state({ ...DEFAULT_LAYOUT_PARAMS });
	let isRestoringCollapsedState = false;

	// ELK reads and writes live Cytoscape scratch data asynchronously. Defer
	// reconciliation until it finishes so discoveries use the settled positions.
	let activeLayout: cytoscape.Layouts | undefined;

	function runElkLayout() {
		if (!cy || cy.nodes().empty() || activeLayout) return;
		motion?.finish();
		const params = untrack(() => ({ ...layoutParams }));
		const fixed = fixedPositionsForLayout(cy, manualPositions);
		const layout = elementsForGraphLayout(cy).layout(createElkLayout(positions, params, fixed));
		activeLayout = layout;
		layout.one('layoutstop', () => {
			if (activeLayout !== layout) return;
			activeLayout = undefined;
			restoreManualPositions(cy, manualPositions);
			cy.fit(cy.nodes(':visible'), params.viewportPadding);
			if (cy.zoom() > 2) cy.zoom(2);
			cy.center(cy.nodes(':visible'));
			savePositions();
			if (layoutPending) layoutRetryVersion += 1;
		});
		layout.run();
	}

	const theme: { isDark: boolean } = getContext('theme');

	// Re-apply cytoscape styles when theme changes
	$effect(() => {
		const isDark = theme.isDark;
		if (cy) {
			const textColor = isDark ? 'white' : 'black';
			cy.nodes().style('color', textColor);
			cy.nodes("node[kind='K8sCredential']").style(
				'background-image',
				getK8sCredentialIcon(isDark)
			);
			// Resolved per node: an inline style would otherwise clobber the
			// per-OS icon the stylesheet picks for this kind.
			cy.nodes("node[kind='UnknownSystem']").forEach((node) => {
				node.style(
					'background-image',
					getUnknownSystemIcon(isDark, (node.data('entity') as { os?: unknown } | undefined)?.os)
				);
			});
			cy.edges('[!informational]').style({
				color: textColor,
				'line-color': textColor,
				'target-arrow-color': textColor
			});
		}
	});

	$effect(() => {
		if (browser) {
			sessionStorage.setItem(FILTER_EDGE_KEY, JSON.stringify([...hiddenEdgeTypes].sort()));
		}
		if (cy) {
			applyEdgeTypeFilters(cy, hiddenEdgeTypes);
		}
	});

	// Keep Cytoscape's visual selection in sync when another UI surface (for
	// example the operation timeline) changes the bound selected entity.
	$effect(() => {
		const id = selectedObjectId;
		if (!cy) return;

		if (!id) {
			cy.$(':selected').unselect();
			return;
		}

		const element = cy.getElementById(id);
		if (element.empty()) {
			// An off-graph entity (a listener, which rides on its C2 as a badge)
			// has nothing to highlight - but the graph must not keep a stale node
			// highlighted while the armory targets something else.
			cy.$(':selected').unselect();
			return;
		}
		if (element.selected()) return;

		cy.batch(() => {
			element.select();
			cy.$(':selected').not(element).unselect();
		});
	});

	onMount(() => {
		if (browser) {
			window.addEventListener('keydown', handleKeyPress);
		}
		positions = loadPositions();
		manualPositions = loadPositions(MANUAL_POS_KEY);
		zoom = getZoomLevelOrDefault(2);
		const prevPan = getPanPositionOrDefault(undefined);
		cy = cytoscape({
			container: graphContainer, // container to render in
			elements: { nodes, edges },
			// Our style table declares property values as plain strings, where
			// cytoscape's StylesheetJson wants literal unions ('text-wrap' must be
			// 'none' | 'wrap' | 'ellipsis'). Satisfying that needs `as const` across
			// the whole table, so the widening is asserted away here instead. A
			// precise type, not any: a bad selector or style key still fails to build.
			style: getGraphStyle(theme.isDark) as cytoscape.StylesheetJson,
			layout: { name: 'preset' },
			zoom,
			wheelSensitivity: 0.1
		});
		motion = graphMotion(cy);
		if (prevPan) {
			cy.pan(prevPan);
		}
		if (typeof ResizeObserver !== 'undefined') {
			graphResizeObserver = new ResizeObserver(([entry]) => {
				if (!entry || entry.contentRect.width === 0 || entry.contentRect.height === 0) return;
				cy.resize();
				if (layoutPending) layoutRetryVersion += 1;
			});
			graphResizeObserver.observe(graphContainer);
		}

		// Initialize expand-collapse extension
		let api: cytoscape.ExpandCollapseApi | null;
		try {
			api = cy.expandCollapse({
				layoutBy: null,
				fisheye: false,
				animate: true,
				animationDuration: 300,
				undoable: false,
				cueEnabled: true,
				expandCollapseCuePosition: 'top-left',
				expandCollapseCueSize: 12,
				expandCollapseCueLineSize: 8,
				expandCollapseCueSensitivity: 1,
				allowNestedEdgeCollapse: true,
				edgeTypeInfo: 'name',
				groupEdgesOfSameTypeOnCollapse: true,
				zIndex: 999
			});
		} catch (error) {
			console.error('Error initializing expand-collapse:', error);
			api = null;
		}

		// Use the plugin for explicit toggles and initial collapse preferences.
		expandCollapseApi = api;

		cy.on('expandcollapse.aftercollapse', (event) => {
			handleAfterCollapse(event.target);
			saveCollapsedNodes();
		});

		cy.on('expandcollapse.beforeexpand', (event) => {
			// New children discovered while closed have no plugin coordinates.
			const node = event.target;
			positions[node.id()] = { ...node.position() };
		});

		cy.on('expandcollapse.afterexpand', (event) => {
			restoreConsolidatedEdges(cy, event.target);
			if (isRestoringCollapsedState) return;
			// Restored children are the snapshot from collapse time. Bring them
			// up to date before measuring or drawing the expanded subtree.
			const { added } = reconcileGraph(cy, campaignState.graph, positions);
			if (added.size) {
				const previous = new Set(
					cy
						.nodes()
						.map((n) => n.id())
						.filter((id) => !added.has(id))
				);
				placeNewNodes(elementsForGraphLayout(cy), previous, layoutParams);
			}
			applyCompromisedStyle(cy);
			applyNamespaceFilters(cy, hiddenNamespaces);
			applyEdgeTypeFilters(cy, hiddenEdgeTypes);
			resolveExpansion(event.target, layoutParams, manualPositions);
			savePositions();
			saveCollapsedNodes();
		});

		// `unselect` handler must be registered first because it resets selectedNode (in case nothing is selected anymore)
		cy.on('unselect', resetSelection);
		cy.on('select', handleSelection);
		cy.on('mouseover', 'edge', (event) => event.target.addClass('hovered'));
		cy.on('mouseout', 'edge', (event) => event.target.removeClass('hovered'));

		cy.on('dragfreeon', 'node', handleManualPositionChange);
		cy.on('pan', (e) => {
			pan = e.target.pan();
			sessionStorage.setItem(PAN_KEY, JSON.stringify(pan));
		});
		cy.on('scrollzoom', saveZoom);
		cy.on('pinchzoom', saveZoom);
	});

	onDestroy(() => {
		motion?.destroy();
		activeLayout = undefined;
		saveGraphLayout();
		graphResizeObserver?.disconnect();
		if (browser) {
			window.removeEventListener('keydown', handleKeyPress);
		}
	});

	// Track campaign ID changes and reset layout when campaign changes
	let previousCampaignId = $state(campaignState.campaignId);
	$effect(() => {
		const currentCampaignId = campaignState.campaignId;
		// Only reset if campaign actually changed (not just on mount)
		if (previousCampaignId !== currentCampaignId && previousCampaignId !== undefined) {
			console.log(
				`Campaign changed from ${previousCampaignId} to ${currentCampaignId}, resetting layout`
			);
			// Clear only graph-specific keys, not all sessionStorage
			sessionStorage.removeItem(POS_KEY);
			sessionStorage.removeItem(MANUAL_POS_KEY);
			sessionStorage.removeItem(PAN_KEY);
			sessionStorage.removeItem(ZOOM_KEY);
			sessionStorage.removeItem(COLLAPSED_KEY); // Don't clear FILTER_NS_KEY - preserve namespace filter across campaigns
			positions = {};
			manualPositions = {};
			activeLayout = undefined;
			motion?.finish();
			previousNodeIds.clear();
			previousParents.clear();
			previousWorkloadCompoundIds.clear();
			// Don't reset namespaceFilterOverrides - user preferences should persist
		}
		previousCampaignId = currentCampaignId;
	});

	// Keep identical filter results stable across status-only snapshots.
	const namespaceFilterKey = $derived(JSON.stringify([...hiddenNamespaces].sort()));

	// Persist only explicit user overrides. The configured policy remains the
	// default for namespaces discovered after the graph first loads.
	$effect(() => {
		if (browser) {
			sessionStorage.setItem(FILTER_NS_KEY, JSON.stringify(namespaceFilterOverrides));
		}
		void namespaceFilterKey;
		if (cy) {
			applyNamespaceFilters(
				cy,
				untrack(() => hiddenNamespaces)
			);
		}
	});

	$effect(() => {
		void layoutRetryVersion;
		cy.invalidateDimensions();
		const graph = campaignState.graph;
		if (activeLayout) {
			layoutPending = true;
			return;
		}

		if (Object.keys(graph).length > 0) {
			try {
				if (graph.nodes === undefined) {
					console.warn('Graph data is incomplete:', graph);
				} else {
					// Clean up stale position entries before processing
					const currentNodeIds = new Set(graph.nodes.map((n) => n.id));
					const initial = previousNodeIds.size === 0;
					const hasNewNodes = graph.nodes.some((n) => !previousNodeIds.has(n.id));
					const hasFewerNodes = previousNodeIds.size > currentNodeIds.size;
					if (initial || hasNewNodes) {
						const rect = graphContainer.getBoundingClientRect();
						if (!rect.width || !rect.height) {
							layoutPending = true;
							return;
						}
					}
					layoutPending = false;
					// Aliases must inherit the destination, never an in-flight position.
					if (hasNewNodes) motion?.settle();
					const focusedId = untrack(() => selectedObjectId);
					const { stable, aliasesBySource, renamed, inherited, pins } = inheritAliasPositions(
						cy,
						campaignState.entityAliases,
						previousNodeIds,
						currentNodeIds,
						positions,
						manualPositions,
						focusedId
					);
					const selection = aliasesBySource.get(focusedId);
					Object.assign(positions, inherited);
					// Freeze the settled origins, including aliases, before compound expansion
					// or reconciliation can change coordinates and before saving destinations.
					const previousPositions =
						hasNewNodes && !initial ? structuredClone(positions) : undefined;
					Object.assign(manualPositions, pins);
					let positionsChanged = renamed.size > 0;
					Object.keys(positions).forEach((id) => {
						if (!currentNodeIds.has(id)) {
							delete positions[id];
							positionsChanged = true;
						}
					});
					Object.keys(manualPositions).forEach((id) => {
						if (!currentNodeIds.has(id)) {
							delete manualPositions[id];
							positionsChanged = true;
						}
					});

					// Persist cleaned positions immediately to avoid re-loading stale data
					if (positionsChanged && browser) {
						sessionStorage.setItem(POS_KEY, JSON.stringify(positions));
						sessionStorage.setItem(MANUAL_POS_KEY, JSON.stringify(manualPositions));
					}

					isRestoringCollapsedState = true;
					let compounds;
					try {
						compounds = prepareCompounds(
							cy,
							expandCollapseApi,
							graph.nodes,
							previousParents,
							renamed
						);
					} finally {
						isRestoringCollapsedState = false;
					}
					const { parents, collapse, reveal } = compounds;
					if (compounds.changed) saveCollapsedNodes();
					const { changed, topology, workloads, newEdges } = reconcileGraph(cy, graph, positions);
					applyCompromisedStyle(cy, changed);
					if (initial && browser && sessionStorage.getItem(COLLAPSED_KEY) !== null) {
						try {
							for (const id of JSON.parse(sessionStorage.getItem(COLLAPSED_KEY)!)) collapse.add(id);
						} catch {
							workloads.forEach((id) => collapse.add(id));
						}
					} else {
						workloads.forEach((id) => {
							if (!previousWorkloadCompoundIds.has(id) && !reveal.has(id)) collapse.add(id);
						});
					}
					// Collapse nested groups inside out, exactly once on creation.
					const targets = [...collapse]
						.map((id) => cy.$id(id))
						.filter((n) => n.nonempty() && n.isParent())
						.sort((a, b) => b.ancestors().length - a.ancestors().length);
					for (const node of targets) expandCollapseApi?.collapse(node);
					if (topology || targets.length) {
						untrack(() => {
							applyNamespaceFilters(cy, hiddenNamespaces);
							applyEdgeTypeFilters(cy, hiddenEdgeTypes);
						});
					}

					if (initial) runElkLayout();
					else if (hasNewNodes || hasFewerNodes || topology) {
						if (hasNewNodes)
							placeNewNodes(
								elementsForGraphLayout(cy),
								stable,
								untrack(() => ({ ...layoutParams })),
								manualPositions
							);
						else motion?.settle();
						savePositions();
					}
					if (!initial && (changed.nonempty() || newEdges.length))
						motion?.play(previousPositions, stable, changed, newEdges);
					previousNodeIds = currentNodeIds;
					previousParents = parents;
					previousWorkloadCompoundIds = workloads;

					untrack(() => {
						if (selection && selection !== selectedObjectId && currentNodeIds.has(selection)) {
							selectedObjectId = selection;
							selectedObject = graph.nodes.find((n) => n.id === selection);
							return;
						}
						// update the currently selected graph object
						if (selectedObject !== undefined) {
							if ('entity' in selectedObject && selectedObject.entity !== undefined) {
								const el = graph.nodes.find((n) => n.id === selectedObjectId);
								selectedObject = el;
							} else {
								const el = graph.edges.find((n) => n.id === selectedObjectId);
								if (el) {
									selectedObject = el;
								} else {
									selectedObject = undefined;
									selectedObjectId = '';
									clearSelectionFocus();
								}
							}
						}
					});
				}
			} catch (e) {
				console.error('Error updating graph:', e);
				toaster.create({
					title: 'Graph error',
					description: 'Error updating graph: ' + e,
					type: 'error'
				});
			}
		}
	});

	function saveCollapsedNodes() {
		if (!browser || !cy) return;
		const ids: string[] = [];
		cy.nodes(COLLAPSED_NODES).forEach((n) => {
			ids.push(n.id());
		});
		sessionStorage.setItem(COLLAPSED_KEY, JSON.stringify(ids));
	}

	function savePositions() {
		if (cy === undefined) {
			console.error('Cytoscape instance is undefined, cannot save positions');
			return;
		}
		const map: PosMap = {};
		cy.nodes().forEach((n) => {
			map[n.id()] = { ...n.position() };
		});
		positions = map;
		sessionStorage.setItem(POS_KEY, JSON.stringify(positions));
	}

	/**
	 * Remember only the node the user explicitly grabbed. Cytoscape emits
	 * `dragfreeon` once for that node even when a compound carried descendants.
	 */
	function handleManualPositionChange(event: cytoscape.EventObject) {
		const node = event.target as cytoscape.NodeSingular;
		captureManualPosition(node, manualPositions);
		if (browser) {
			sessionStorage.setItem(MANUAL_POS_KEY, JSON.stringify(manualPositions));
		}
		savePositions();
	}

	function saveZoom() {
		if (browser) {
			sessionStorage.setItem(ZOOM_KEY, JSON.stringify(cy.zoom()));
		}
	}

	function saveGraphLayout() {
		if (browser) {
			if (cy === undefined) {
				console.error('Cytoscape instance is undefined, cannot save graph layout');
				return;
			}
			console.log('Saving graph layout');
			savePositions();
			saveZoom();
			sessionStorage.setItem(PAN_KEY, JSON.stringify(cy.pan()));
		}
	}

	function loadPositions(key = POS_KEY): PosMap {
		if (!browser) return {};
		try {
			const stored = JSON.parse(sessionStorage.getItem(key) ?? '{}');
			const validated: PosMap = {};
			for (const [id, pos] of Object.entries(stored)) {
				if (isValidPosition(pos)) {
					validated[id] = pos;
				} else {
					console.warn(`Invalid position for node ${id}, skipping`);
				}
			}
			return validated;
		} catch (e) {
			console.error('Error loading positions:', e);
			return {};
		}
	}

	function getZoomLevelOrDefault(defaultValue: number) {
		if (browser) {
			const zoom = sessionStorage.getItem(ZOOM_KEY);
			return zoom ? JSON.parse(zoom) : defaultValue;
		}
		return defaultValue;
	}

	function getPanPositionOrDefault(defaultValue: Pos | undefined): Pos | undefined {
		if (browser) {
			const pan = sessionStorage.getItem(PAN_KEY);
			return pan ? JSON.parse(pan) : defaultValue;
		}
		return defaultValue;
	}

	function handleSelection(event: cytoscape.EventObject) {
		let el = event.target;
		selectedObject = el.data();
		selectedObjectId = el.data()['id'];
		focusSelection(el);
		console.group('Selected Graph object');
		console.log(el.data());
		console.log(el.classes());
		console.groupEnd();
	}

	function resetSelection(_event: cytoscape.EventObject) {
		// Switching selection selects the new element before unselecting the old
		// one. Do not let the old element's event clear the shared selection.
		if (cy.$(':selected').length > 0) return;
		// Nor when the selection moved to an entity that has no node of its own,
		// such as a listener: unselecting the C2 it hangs off must not clear it.
		if (selectedObjectId && cy.getElementById(selectedObjectId).empty()) return;
		selectedObject = undefined;
		selectedObjectId = '';
		clearSelectionFocus();
	}

	function clearSelectionFocus() {
		cy?.elements().removeClass('context-dimmed');
	}

	/**
	 * Keep the selected element and its immediate graph context prominent.
	 * Compound ancestors remain visible as quiet orientation boundaries.
	 */
	function focusSelection(element: cytoscape.NodeSingular | cytoscape.EdgeSingular) {
		if (!cy) return;
		const visible = cy.elements(':visible');
		let context: cytoscape.CollectionReturnValue;

		if (element.isNode()) {
			context = element.closedNeighborhood();
			if (element.isParent()) {
				// Reveal exactly one containment level. Nested compounds remain useful
				// orientation points without also exposing their own children.
				const children = element.children();
				context = context.union(children);
				const contextNodeIds = new Set<string>();
				context.nodes().forEach((node) => {
					contextNodeIds.add(node.id());
				});
				const internalEdges = visible
					.edges()
					.filter(
						(edge) =>
							contextNodeIds.has(edge.source().id()) && contextNodeIds.has(edge.target().id())
					);
				context = context.union(internalEdges);
			}
		} else {
			const endpoints = element.source().union(element.target());
			context = element.union(endpoints);
		}

		// Preserve compound boundaries for every prominent node without pulling
		// unrelated siblings into focus.
		context.nodes().forEach((node) => {
			context = context.union(node.ancestors());
		});

		visible.addClass('context-dimmed');
		context.removeClass('context-dimmed');
	}

	function handleKeyPress(event: KeyboardEvent) {
		// Keyboard actions must never run while an operator is entering text.
		const target = event.target;
		if (
			target instanceof HTMLElement &&
			(target.matches('input, textarea, select, [contenteditable="true"]') ||
				target.closest('input, textarea, select, [contenteditable="true"]'))
		) {
			return;
		}
		if (!event.repeat && event.key === 'Delete' && isSessionEdge(selectedObject)) {
			event.preventDefault();
			onSessionAction?.(selectedObject);
			return;
		}

		if (event.key === 't' && !searchOpen) {
			event.preventDefault();
			openSearch();
		}
	}

	function isSessionEdge(object: Node | Edge | undefined): object is Edge {
		return (
			object?.name === 'c2.session' && 'sourceId' in object && typeof object.sessionId === 'string'
		);
	}

	function openSearch() {
		searchOpen = true;
	}

	function handleAfterCollapse(node: cytoscape.NodeSingular) {
		applyCompromisedStyle(cy, node);
		// After the expand-collapse plugin re-points every child edge at the
		// collapsed compound, merge parallel edges sharing the same directed pair
		// into one meta-edge so the node shows a single edge per relation to each
		// external neighbour instead of one per hidden child.
		consolidateCollapsedEdges(cy, node);
		applyEdgeTypeFilters(cy, hiddenEdgeTypes);
	}
</script>

<div class={['graph-wrapper', className]}>
	<div id="graph" bind:this={graphContainer}></div>
	<C2Badges
		{cy}
		nodes={campaignState.graph?.nodes}
		onselect={(entityId) => {
			// Listeners and redirectors are real entities, so selecting one scopes
			// the armory to the actions that target it. Neither has a cytoscape node
			// - the effect watching selectedObjectId finds nothing to select, which
			// is correct.
			selectedObjectId = entityId;
		}}
	/>
	<div class="absolute right-3 bottom-1 z-50 flex items-end gap-1">
		<GraphLayoutPlayground bind:params={layoutParams} onRelayout={runElkLayout} />
		<GraphFilter
			{availableNamespaces}
			{hiddenNamespaces}
			{availableEdgeTypes}
			{hiddenEdgeTypes}
			hasOverrides={hasNamespaceFilterOverrides}
			onToggleNamespace={(namespace) => {
				namespaceFilterOverrides = toggleNamespaceOverride(
					namespace,
					campaignState.uiConfig.namespaces,
					namespaceFilterOverrides
				);
			}}
			onToggleEdgeType={(edgeType) => {
				hiddenEdgeTypes = toggleHiddenEdgeType(hiddenEdgeTypes, edgeType);
			}}
			onClearAll={() => {
				namespaceFilterOverrides = clearAllNamespaceFilters();
				hiddenEdgeTypes = new Set();
			}}
			onRestoreConfigured={() => {
				namespaceFilterOverrides = restoreConfiguredNamespaceFilters();
				hiddenEdgeTypes = new Set();
			}}
		/>
	</div>
</div>

<GraphNodeSelector {cy} bind:isOpen={searchOpen} />

<style>
	.graph-wrapper {
		position: relative;
		width: 100%;
		height: 100%;
	}

	#graph {
		width: 100%;
		height: 100%;
		display: block;
		position: absolute;
		inset: 0;
		background-color: var(--color-tertiary-surface-800-200, transparent);
		z-index: 0;
	}
</style>
