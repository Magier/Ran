import { COLLAPSED_NODE_CLASS } from './graph_compounds';
import type cytoscape from 'cytoscape';
import type { Edge } from '#lib/api/index.js';
import { hasKnowledgeProvenance } from '#lib/knowledgeProvenance.js';
import { isInformational } from './edge_categories';

/** A graph edge as cytoscape holds it: the API edge plus the flags our styles key off. */
export type CyEdge = {
	data: Edge & {
		source: string;
		target: string;
		broken: boolean;
		scenarioProvided: boolean;
		informational: boolean;
	};
};

/**
 * Build the cytoscape element data for one graph edge.
 *
 * Every optional flag the stylesheet keys off is spelled out, falsy values
 * included. Cytoscape's `data(obj)` merges rather than replaces, so a key the
 * backend omits keeps whatever the element already carried: `broken` is sent
 * only while true, and without a falsy counterpart an edge that once lost its
 * session would stay styled as broken forever, including after the session came
 * back.
 */
export function toCyEdge(e: Edge): CyEdge {
	return {
		data: {
			source: e.sourceId,
			target: e.targetId,
			...e,
			broken: e.broken ?? false,
			scenarioProvided: hasKnowledgeProvenance(e.provenance, 'scenario'),
			informational: isInformational(e.name)
		}
	};
}

/**
 * Class applied to original edges that we hide when consolidating a collapsed
 * compound node's edges into a single meta-edge. It marks them as "hidden by
 * collapse" so other visibility passes (e.g. hideRedundantInformationalEdges)
 * leave them alone instead of re-showing them - mirroring the role the
 * 'namespace-filtered' class plays for the namespace filter.
 */
export const COLLAPSED_EDGE_CLASS = 'collapsed-consolidated';
export const EDGE_FILTERED_CLASS = 'edge-type-filtered';

/**
 * After a compound node is collapsed, the expand-collapse plugin re-points every
 * child edge at the parent, producing one visible edge per child even when they
 * share the same directed source/target pair. Consolidate those parallel edges
 * into a single meta-edge per directed pair so the collapsed node shows one edge
 * per relation to each external neighbour instead of one edge per hidden child.
 */
export function consolidateCollapsedEdges(cy: cytoscape.Core, node: cytoscape.NodeSingular) {
	// Consider all VISIBLE connected edges. This includes meta-edges produced by
	// already-collapsed descendants (e.g. collapsed Deployments inside a Namespace),
	// so their groups merge upward into this node's meta-edge. It is also naturally
	// idempotent: after consolidation the underlying edges are hidden, so a repeat
	// call sees only the single visible meta-edge per pair (group size 1 → skipped).
	const connectedEdges = node.connectedEdges().filter((e) => e.visible());

	// Group by directed source->target pair
	const edgeGroups = new Map<string, cytoscape.EdgeSingular[]>();

	connectedEdges.forEach((edge) => {
		const sourceId = edge.source().id();
		const targetId = edge.target().id();
		if (sourceId === targetId) return; // skip self-loops
		const key = `${sourceId}->${targetId}`;
		if (!edgeGroups.has(key)) {
			edgeGroups.set(key, []);
		}
		edgeGroups.get(key)!.push(edge);
	});

	// Consolidate groups with multiple edges into a single meta-edge
	edgeGroups.forEach((edges, key) => {
		if (edges.length <= 1) return; // single edge, nothing to consolidate

		const separator = '->';
		const sepIndex = key.indexOf(separator);
		const sourceId = key.substring(0, sepIndex);
		const targetId = key.substring(sepIndex + separator.length);
		const metaEdgeId = `meta-${sourceId}-to-${targetId}`;

		// Remove a prior meta-edge for this pair if it exists
		const existing = cy.getElementById(metaEdgeId);
		if (existing.length > 0) existing.remove();

		// Hide all edges in this group. Tag them so later visibility passes
		// (hideRedundantInformationalEdges) know they were hidden by collapse
		// and must not re-show them.
		edges.forEach((e) => {
			e.addClass(COLLAPSED_EDGE_CLASS);
			e.hide();
		});

		const edgeTypes = edges.flatMap((edge) => {
			const nestedTypes = edge.data('edgeTypes');
			return Array.isArray(nestedTypes) ? nestedTypes : [edge.data('name')];
		});
		const edgeTypeInformational = Object.assign(
			{},
			...edges.map((edge) => {
				const nestedInfo = edge.data('edgeTypeInformational');
				if (nestedInfo && typeof nestedInfo === 'object') return nestedInfo;
				return { [edge.data('name')]: Boolean(edge.data('informational')) };
			})
		);

		// Build a descriptive label from unique edge names
		const uniqueNames = [...new Set(edgeTypes)].filter(Boolean);
		const label = uniqueNames.length === 1 ? uniqueNames[0] : `${edges.length} relations`;

		// Inherit the informational styling (subdued gray/dotted) only when every
		// consolidated edge was informational. If any underlying edge is actionable,
		// the group represents a meaningful relation and should look actionable.
		const informational = edges.every((e) => Boolean(e.data('informational')));

		cy.add({
			group: 'edges',
			data: {
				id: metaEdgeId,
				source: sourceId,
				target: targetId,
				name: label,
				informational,
				edgeTypes,
				edgeTypeInformational,
				collapsedEdges: edges.map((e) => e.id()),
				isMetaEdge: true
			}
		});
	});
}

/**
 * Reverse of consolidateCollapsedEdges for a node about to be (or just) expanded:
 * remove our custom meta-edges touching this node and restore the original edges
 * we hid, clearing the collapse marker so normal visibility logic applies again.
 */
export function restoreConsolidatedEdges(cy: cytoscape.Core, node: cytoscape.NodeSingular) {
	cy.edges('[?isMetaEdge]').forEach((metaEdge) => {
		const source = metaEdge.source().id();
		const target = metaEdge.target().id();

		if (source === node.id() || target === node.id()) {
			const collapsedEdgeIds: string[] = metaEdge.data('collapsedEdges') || [];

			// Show back the edges we hid and clear the collapse marker
			collapsedEdgeIds.forEach((edgeId: string) => {
				const edge = cy.getElementById(edgeId);
				if (edge.length > 0) {
					edge.removeClass(COLLAPSED_EDGE_CLASS);
					edge.show();
				}
			});

			metaEdge.remove();
		}
	});
}

/**
 * Hide nodes (and their edges) belonging to the specified namespaces.
 * Uses the 'namespace-filtered' class to track which elements were hidden
 * by this filter, so other hide/show logic isn't affected.
 */
export function applyNamespaceFilters(cy: cytoscape.Core, hidden: ReadonlySet<string>) {
	const filtered = new Set<string>();
	cy.nodes().forEach((n) => {
		if (!hidden.has(n.data('name')) || !(n.isParent() || n.hasClass(COLLAPSED_NODE_CLASS))) return;
		filtered.add(n.id());
		n.descendants().forEach((child) => {
			filtered.add(child.id());
		});
	});
	cy.elements().forEach((el: cytoscape.NodeSingular | cytoscape.EdgeSingular) => {
		const hide = el.isNode()
			? filtered.has(el.id())
			: filtered.has(el.source().id()) || filtered.has(el.target().id());
		if (hide === el.hasClass('namespace-filtered')) return;
		el.toggleClass('namespace-filtered', hide);
		if (hide) el.hide();
		else if (!el.hasClass(COLLAPSED_EDGE_CLASS) && !el.hasClass(EDGE_FILTERED_CLASS)) el.show();
	});
	hideRedundantInformationalEdges(cy);
}

/**
 * Hide informational edges between a node pair when a non-informational
 * (actionable/factual) edge already exists for that same pair in the same direction.
 * Additionally, always hide "runs-on" edges when ANY other edge (informational
 * or not) exists for that pair, since runs-on is purely structural noise.
 * Skips edges hidden by the namespace filter or by compound-node collapse, so
 * this pass never re-shows an edge another feature deliberately hid.
 */
export function hideRedundantInformationalEdges(cy: cytoscape.Core) {
	// Collect directed node-pairs that have at least one non-informational, non-filtered edge
	const hasActionableEdge = new Set<string>();
	// Collect directed node-pairs that have any non-filtered edge (keyed by pair + edge name)
	const pairEdgeNames = new Map<string, Set<string>>();

	cy.edges().forEach((e) => {
		if (
			e.hasClass('namespace-filtered') ||
			e.hasClass(EDGE_FILTERED_CLASS) ||
			e.hasClass(COLLAPSED_EDGE_CLASS)
		)
			return;
		const pair = `${e.source().id()}->${e.target().id()}`;
		if (!e.data('informational')) {
			hasActionableEdge.add(pair);
		}
		// Track all edge names per directed pair
		if (!pairEdgeNames.has(pair)) pairEdgeNames.set(pair, new Set());
		pairEdgeNames.get(pair)!.add(e.data('name'));
	});

	// Hide informational edges whose directed pair has an actionable edge.
	// For "runs-on", hide when ANY other edge exists for the same pair.
	cy.edges('[?informational]').forEach((e) => {
		if (e.hasClass('namespace-filtered') || e.hasClass(EDGE_FILTERED_CLASS)) return;
		// Edges hidden by a compound collapse are represented by a meta-edge; leave
		// them hidden so collapsing doesn't get undone by this pass.
		if (e.hasClass(COLLAPSED_EDGE_CLASS)) return;
		const pair = `${e.source().id()}->${e.target().id()}`;
		const name = e.data('name');

		const hide =
			name === 'runs-on' ? (pairEdgeNames.get(pair)?.size ?? 0) > 1 : hasActionableEdge.has(pair);
		if (hide !== (e.style('display') === 'none')) {
			if (hide) e.hide();
			else e.show();
		}
	});
}

/** Apply relation-type visibility without disturbing namespace or collapse hiding. */
export function applyEdgeTypeFilters(cy: cytoscape.Core, hiddenEdgeTypes: ReadonlySet<string>) {
	cy.edges().forEach((edge) => {
		const meta = edge.data('isMetaEdge');
		const types: string[] =
			meta && Array.isArray(edge.data('edgeTypes')) ? edge.data('edgeTypes') : [edge.data('name')];
		const visible = types.filter((type) => !hiddenEdgeTypes.has(type));
		const hide = visible.length === 0;
		if (hide !== edge.hasClass(EDGE_FILTERED_CLASS)) {
			edge.toggleClass(EDGE_FILTERED_CLASS, hide);
			if (hide) edge.hide();
			else if (!edge.hasClass('namespace-filtered') && !edge.hasClass(COLLAPSED_EDGE_CLASS))
				edge.show();
		}
		if (hide || !meta) return;
		const unique = [...new Set(visible)];
		const name = unique.length === 1 ? unique[0] : `${visible.length} relations`;
		const info: Record<string, boolean> = edge.data('edgeTypeInformational') ?? {};
		const informational = unique.every((type) => Boolean(info[type]));
		if (name !== edge.data('name') || informational !== edge.data('informational'))
			edge.data({ name, informational });
	});

	hideRedundantInformationalEdges(cy);
}

/**
 * Build the layout collection from visible nodes while retaining filtered
 * relations between them. Relation toggles are visual preferences and should
 * not disconnect the layout graph or change node placement.
 */
export function elementsForGraphLayout(cy: cytoscape.Core): cytoscape.CollectionReturnValue {
	const visibleElements = cy.elements(':visible');
	const visibleNodeIds = new Set(cy.nodes(':visible').map((node) => node.id()));
	const filteredEdgesBetweenVisibleNodes = cy
		.edges(`.${EDGE_FILTERED_CLASS}`)
		.filter(
			(edge) =>
				!edge.hasClass('namespace-filtered') &&
				!edge.hasClass(COLLAPSED_EDGE_CLASS) &&
				visibleNodeIds.has(edge.source().id()) &&
				visibleNodeIds.has(edge.target().id())
		);

	return visibleElements.union(filteredEdgesBetweenVisibleNodes);
}
