import { ancestorChain } from './graph_compounds';

export type Box = { x1: number; y1: number; x2: number; y2: number };
export type Item = { id: string; box: Box; existing: boolean };
export type Link = { source: string; target: string };
export type Gap = { x: number; y: number };

function center(box: Box) {
	return { x: (box.x1 + box.x2) / 2, y: (box.y1 + box.y2) / 2 };
}

export function overlaps(a: Box, b: Box, gap: Gap = { x: 0, y: 0 }) {
	return a.x1 < b.x2 + gap.x && a.x2 + gap.x > b.x1 && a.y1 < b.y2 + gap.y && a.y2 + gap.y > b.y1;
}

function inside(box: Box, view: Box) {
	return box.x1 >= view.x1 && box.x2 <= view.x2 && box.y1 >= view.y1 && box.y2 <= view.y2;
}

function visibleArea(b: Box, view: Box) {
	return (
		Math.max(0, Math.min(b.x2, view.x2) - Math.max(b.x1, view.x1)) *
		Math.max(0, Math.min(b.y2, view.y2) - Math.max(b.y1, view.y1))
	);
}

// Keep discoveries in the next column. Search vertically in both directions
// from the source, preserving the configured gap even for unequal label sizes.
function adjacent(
	box: Box,
	anchor: Box,
	occupied: Box[],
	gap: Gap,
	view?: Box,
	obstacles: Box[] = []
) {
	const w = box.x2 - box.x1;
	const h = box.y2 - box.y1;
	const { x, y } = center(anchor);
	const top = y - h / 2;
	const right = anchor.x2 + gap.x;
	const all = [...occupied, ...obstacles];

	function rows(left: number) {
		const at = (y1: number) => ({ x1: left, x2: left + w, y1, y2: y1 + h });
		const blockers = all.filter((b) => left < b.x2 + gap.x && left + w + gap.x > b.x1);
		let below = at(top);
		let above = below;
		for (const b of blockers.sort((a, b) => a.y1 - b.y1)) {
			if (overlaps(below, b, gap)) below = at(b.y2 + gap.y);
		}
		for (const b of blockers.sort((a, b) => b.y2 - a.y2)) {
			if (overlaps(above, b, gap)) above = at(b.y1 - gap.y - h);
		}
		return below.y1 - top <= top - above.y1 ? [below, above] : [above, below];
	}

	const forward = rows(right);
	// A compound growing around a neighbor would enclose it, even when the
	// child's own box clears it. Grow vertically inside the parent instead.
	const blocked = obstacles.some((b) =>
		overlaps({ x1: right, x2: right + w, y1: top, y2: top + h }, b, gap)
	);
	if (!blocked) {
		const fit = forward.find((b) => !view || inside(b, view));
		if (fit) return fit;
	}
	// At the viewport edge, wrap above or below the source. Never fall back
	// to a predecessor's column just because there is empty space on the left.
	if (blocked || !view) return rows(x - w / 2)[0];
	const wrap = Math.max(x - w / 2, Math.min(right, view.x2 - w));
	const vertical = rows(wrap);
	if (wrap !== x - w / 2) vertical.push(...rows(x - w / 2));
	const fit = vertical.find((b) => inside(b, view));
	if (fit) return fit;
	return [...forward, ...vertical].reduce((best, b) =>
		visibleArea(b, view) > visibleArea(best, view) ? b : best
	);
}

/** Lay out one sibling group. Only new items receive translations. */
export function placeSiblings(
	items: Item[],
	links: Link[],
	gap: Gap,
	view?: Box,
	obstacles: Box[] = []
) {
	const placed = new Map<string, Box>();
	const pending = new Map<string, Box>();
	const neighbors = new Map<string, string[]>();
	const moves = new Map<string, { x: number; y: number }>();
	for (const { id, box, existing } of items) {
		(existing ? placed : pending).set(id, box);
		neighbors.set(id, []);
	}
	for (const { source, target } of links) {
		neighbors.get(source)?.push(target);
		neighbors.get(target)?.push(source);
	}
	// Process connected discoveries outwards from known nodes, independent of
	// whether a snapshot lists the end of a new chain before its start.
	// Prefer the furthest downstream known neighbor when several share a discovery.
	const queue = [...placed.keys()].sort((a, b) => placed.get(b)!.x2 - placed.get(a)!.x2);
	const frontier = queue.find((id) => !view || inside(placed.get(id)!, view)) ?? queue[0];
	let cursor = 0;
	function place(id: string, anchor?: Box) {
		const original = pending.get(id)!;
		const box = anchor
			? adjacent(original, anchor, [...placed.values()], gap, view, obstacles)
			: original;
		moves.set(id, { x: box.x1 - original.x1, y: box.y1 - original.y1 });
		placed.set(id, box);
		pending.delete(id);
		queue.push(id);
	}
	while (pending.size) {
		if (cursor === queue.length) {
			// A disconnected component starts near the visible graph.
			place(pending.keys().next().value!, placed.get(frontier ?? queue[0]));
		}
		const id = queue[cursor++];
		for (const neighbor of neighbors.get(id)!) {
			if (pending.has(neighbor)) place(neighbor, placed.get(id));
		}
	}
	return moves;
}

// An existing neighbor already has a meaningful position. Slide it along
// one axis just far enough to clear the expanded group and other blockers.
function clearOverlap(box: Box, obstacles: Box[], gap: Gap, minCenterX = -Infinity, view?: Box) {
	// When a new group encloses known nodes, avoid pushing downstream
	// neighbors back across the group's entry point.
	const minX = minCenterX - center(box).x;
	const dx = Math.max(0, minX);
	const candidates = obstacles.flatMap((b) => [
		{ x: b.x2 + gap.x - box.x1, y: 0 },
		{ x: b.x1 - gap.x - box.x2, y: 0 },
		{ x: dx, y: b.y2 + gap.y - box.y1 },
		{ x: dx, y: b.y1 - gap.y - box.y2 }
	]);
	const distance = ({ x, y }: { x: number; y: number }) => Math.abs(x) + Math.abs(y);
	let best;
	let bestArea = -1;
	for (const delta of candidates.sort((a, b) => distance(a) - distance(b))) {
		const { x, y } = delta;
		if (x < minX) continue;
		const next = { x1: box.x1 + x, x2: box.x2 + x, y1: box.y1 + y, y2: box.y2 + y };
		if (obstacles.some((b) => overlaps(next, b, gap))) continue;
		if (!view || inside(next, view)) return delta;
		const area = visibleArea(next, view);
		if (area > bestArea) {
			best = delta;
			bestArea = area;
		}
	}
	return best;
}

type CollisionItem = { id: string; box: Box; pinned: boolean };

/** Compute all translations before applying them to the live sibling group. */
export function collisionMoves(
	items: CollisionItem[],
	gap: Gap,
	expandedId?: string,
	entryX?: number,
	view?: Box
) {
	const expanded = items.find((item) => item.id === expandedId);
	const anchors = items.filter((item) => item.pinned || item === expanded);
	const blocked = new Set<CollisionItem>();
	for (const item of items) {
		if (item.pinned || item === expanded) continue;
		if (anchors.some((a) => overlaps(a.box, item.box))) blocked.add(item);
		else if (!expanded) anchors.push(item);
	}
	const moves = new Map<string, { x: number; y: number }>();
	if (!blocked.size) return moves;
	const occupied = items.filter((item) => !blocked.has(item)).map((item) => item.box);
	for (const item of blocked) {
		const box = item.box;
		const downstream = expanded && center(box).x >= expanded.box.x1;
		const delta = clearOverlap(
			box,
			occupied,
			gap,
			downstream ? entryX : undefined,
			entryX !== undefined ? view : undefined
		);
		if (!delta) {
			occupied.push(box);
			continue;
		}
		moves.set(item.id, delta);
		const { x, y } = delta;
		occupied.push({ x1: box.x1 + x, x2: box.x2 + x, y1: box.y1 + y, y2: box.y2 + y });
	}
	return moves;
}

// Project an edge onto the two siblings directly below its common ancestor.
// For example a C2 inside an operator host anchors a new external system to
// the host boundary, not to the hidden interior of the compound.
function siblingLinks(edges: Link[], parents: ReadonlyMap<string, string | undefined>) {
	const links = new Map<string | undefined, Link[]>();
	const path = (id: string) => [id, ...ancestorChain(id, (key) => parents.get(key))];
	edges.forEach((edge) => {
		const from = path(edge.source);
		const to = path(edge.target);
		let parent: string | undefined;
		while (from.length && to.length && from.at(-1) === to.at(-1)) {
			parent = from.pop();
			to.pop();
		}
		const source = from.pop();
		const target = to.pop();
		if (!source || !target) return;
		if (!links.has(parent)) links.set(parent, []);
		links.get(parent)!.push({ source, target });
	});
	return links;
}

// Plan bottom-up so a parent is measured after all its children have moved.
// New wrappers inherit the stability of previously placed descendants.
export function growthGroups(
	parents: ReadonlyMap<string, string | undefined>,
	edges: Link[],
	previous: ReadonlySet<string>
) {
	const groups = new Map<string | undefined, string[]>();
	const stable = new Set(previous);
	const depth = new Map<string | undefined, number>();
	const wrappers = new Map<string, string[]>();
	for (const [id, parent] of parents) {
		if (!groups.has(parent)) groups.set(parent, []);
		groups.get(parent)!.push(id);
		const path = ancestorChain(id, (key) => parents.get(key));
		depth.set(parent, path.length);
		if (!previous.has(id)) continue;
		for (const ancestor of path) {
			stable.add(ancestor);
			if (previous.has(ancestor)) continue;
			if (!wrappers.has(ancestor)) wrappers.set(ancestor, []);
			wrappers.get(ancestor)!.push(id);
		}
	}
	const links = siblingLinks(edges, parents);
	return [...groups]
		.sort(([a], [b]) => depth.get(b)! - depth.get(a)!)
		.map(([parent, ids]) => {
			const existing = ids.filter((id) => stable.has(id));
			const obstacles =
				existing.length < ids.length && parent && stable.has(parent)
					? (groups.get(parents.get(parent)) ?? []).filter((id) => id !== parent && stable.has(id))
					: [];
			return {
				parent,
				ids,
				existing,
				wrappers: existing.flatMap((id) =>
					wrappers.has(id) ? [{ id, children: wrappers.get(id)! }] : []
				),
				obstacles,
				links: links.get(parent) ?? [],
				useViewport: !parent || stable.has(parent)
			};
		});
}
