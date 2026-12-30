import type cytoscape from 'cytoscape';
import type { Graph } from '#lib/api/index.js';
import { toCyNode, syncNodeParent, preserveSurvivingDescendants, type PosMap } from './graph_nodes';
import { toCyEdge, restoreConsolidatedEdges, consolidateCollapsedEdges } from './graph_edges';
import { workloadCompoundIds } from './workload_compounds';

import { ancestorChain, COLLAPSED_NODES } from './graph_compounds';

// Remember only the fields supplied by the previous projection, keyed by
// the underlying element so remove/restore preserves ownership. Never clear
// plugin metadata such as collapsedChildren or originalEnds.
const ownedKeys = new WeakMap<object, string[]>();
const structural = new Set(['id', 'parent', 'source', 'target']);

// Compare only API-owned fields. The plugin attaches live objects and even
// entire collections to element data, so comparing the whole object is unsafe.
function patch(element: cytoscape.SingularElementReturnValue, data: Record<string, unknown>) {
	const changes: Record<string, unknown> = {};
	const keys = Object.keys(data).filter((key) => !structural.has(key));
	for (const key of ownedKeys.get(element[0]) ?? []) {
		if (!Object.hasOwn(data, key)) changes[key] = undefined;
	}
	ownedKeys.set(element[0], keys);
	for (const key of keys) {
		const value = data[key];
		const old = element.data(key);
		if (
			old === value ||
			(value && typeof value === 'object' && JSON.stringify(old) === JSON.stringify(value))
		)
			continue;
		changes[key] = value;
	}
	if (!Object.keys(changes).length) return false;
	element.data(changes);
	return true;
}

// The plugin removes collapsed descendants from the live collection. Keep
// their authoritative data in the snapshot and project external edges onto
// the outermost collapsed ancestor until the user expands it.
export function reconcileGraph(cy: cytoscape.Core, graph: Graph, positions: PosMap) {
	const nodes = new Map(graph.nodes.map((n) => [n.id, n]));
	const workloads = workloadCompoundIds(graph.nodes);
	const compromised = new Set(
		graph.nodes.filter((n) => n.kind === 'Pod' && n.compromised).map((n) => n.parent)
	);
	const collapsed = new Set(cy.nodes(COLLAPSED_NODES).map((n) => n.id()));
	const parentOf = (id: string) => nodes.get(id)?.parent;
	const endpoints = new Map<string, string>();
	for (const node of graph.nodes) {
		let endpoint = node.id;
		for (const parent of ancestorChain(node.id, parentOf)) {
			if (collapsed.has(parent)) endpoint = parent;
		}
		endpoints.set(node.id, endpoint);
	}
	const visible = graph.nodes.filter((n) => endpoints.get(n.id) === n.id);
	const ids = new Set(visible.map((n) => n.id));
	const changed = cy.collection();
	const added = new Set<string>();
	const newEdges: string[] = [];
	const rebuild = new Set<string>();
	let topology = false;

	const edges = new Map<string, ReturnType<typeof toCyEdge>>();
	for (const edge of graph.edges) {
		const source = endpoints.get(edge.sourceId);
		const target = endpoints.get(edge.targetId);
		if (
			!source ||
			!target ||
			(source === target && (source !== edge.sourceId || target !== edge.targetId))
		)
			continue;
		const def = toCyEdge(edge);
		def.data.source = source;
		def.data.target = target;
		edges.set(edge.id, def);
	}
	function touch(source: string, target: string) {
		topology = true;
		if (collapsed.has(source)) rebuild.add(source);
		if (collapsed.has(target)) rebuild.add(target);
	}
	const removed = cy.edges('[!isMetaEdge]').filter((edge) => {
		const next = edges.get(edge.id())?.data;
		const source = edge.source().id(),
			target = edge.target().id();
		const replace = !next || source !== next.source || target !== next.target;
		if (replace || next?.name !== edge.data('name')) touch(source, target);
		return replace;
	});
	for (const { data } of edges.values()) {
		// A replaced edge may simply follow an alias to its new endpoint.
		const fresh = cy.$id(data.id).empty();
		if (fresh) newEdges.push(data.id);
		if (fresh || removed.getElementById(data.id).nonempty()) touch(data.source, data.target);
	}
	for (const id of rebuild) restoreConsolidatedEdges(cy, cy.$id(id));
	removed.remove();

	const obsolete = cy.nodes().filter((n) => !ids.has(n.id()));
	if (obsolete.nonempty()) {
		preserveSurvivingDescendants(cy, ids);
		obsolete.remove();
		topology = true;
	}
	const defs = visible.map((n) => toCyNode(n, positions));
	const additions = defs.filter((n) => cy.$id(n.id).empty());
	for (const node of additions) {
		added.add(node.id);
		if (node.position) continue;
		for (const ancestor of ancestorChain(node.id, parentOf)) {
			if (positions[ancestor]) {
				node.position = { ...positions[ancestor] };
				break;
			}
		}
	}
	if (additions.length) {
		cy.add(additions);
		topology = true;
	}
	for (const def of defs) {
		const n = cy.$id(def.id);
		const data = def.data;
		const reparented = syncNodeParent(cy, def);
		const updated = patch(n, {
			...data,
			containsCompromised: workloads.has(def.id) && compromised.has(def.id)
		});
		if (updated || reparented || added.has(def.id)) changed.merge(n);
		if (reparented) topology = true;
	}
	for (const def of edges.values()) {
		const edge = cy.$id(def.data.id);
		patch(edge.empty() ? cy.add(def) : edge, def.data);
	}
	for (const id of rebuild) {
		const node = cy.$id(id);
		if (node.nonempty()) consolidateCollapsedEdges(cy, node);
	}
	return { changed: changed.nodes(), added, newEdges, topology, workloads };
}
