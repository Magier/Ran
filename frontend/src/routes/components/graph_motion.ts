import type cytoscape from 'cytoscape';
import type { Pos, PosMap } from './graph_nodes';

const MOVE_MS = 300;
const FADE_MS = 220;
const DISCOVERY_MS = 2000;
const UPDATE_MS = 850;

type Element = cytoscape.NodeSingular | cytoscape.EdgeSingular;
type Move = { node: cytoscape.NodeSingular; from: Pos; to: Pos };
type Highlight = {
	element: Element;
	fresh: boolean;
	parent: boolean;
	fadeStart?: number;
	start: number;
};

// Start a new child inside the part of its group the user already knows.
// Leaf positions drive compound bounds, including nested and new wrappers.
function origin(node: cytoscape.NodeSingular, anchors: Map<string, Pos>) {
	for (const parent of node.ancestors().toArray()) {
		const point = anchors.get(parent.id());
		if (point) return point;
	}
}

export function graphMotion(cy: cytoscape.Core) {
	const preference = window.matchMedia('(prefers-reduced-motion: reduce)');
	const highlights = new Map<string, Highlight>();
	let moves: Move[] = [];
	let started = 0;
	let frame: number | undefined;

	function clear({ element, fadeStart }: Highlight) {
		element.removeStyle('underlay-opacity');
		if (fadeStart !== undefined) element.removeStyle('opacity');
	}
	function move(t: number) {
		const ease = 1 - (1 - t) ** 3;
		for (const { node, from, to } of moves) {
			if (node.removed() || node.grabbed()) continue;
			node.position(
				t === 1 ? to : { x: from.x + (to.x - from.x) * ease, y: from.y + (to.y - from.y) * ease }
			);
		}
		if (t === 1) moves = [];
	}
	function settle() {
		if (moves.length) cy.batch(() => move(1));
	}
	function draw(now: number) {
		cy.batch(() => {
			if (moves.length) move(Math.min(1, Math.max(0, (now - started) / MOVE_MS)));
			for (const [id, h] of highlights) {
				const age = Math.max(0, now - h.start);
				const duration = h.fresh ? DISCOVERY_MS : UPDATE_MS;
				if (age >= duration || h.element.removed()) {
					clear(h);
					highlights.delete(id);
					continue;
				}
				if (h.fadeStart !== undefined) {
					// Read the current stylesheet value underneath our temporary fade.
					// Selection and context dimming can change while a node is appearing.
					h.element.removeStyle('opacity');
					const fade = Math.max(0, now - h.fadeStart) / FADE_MS;
					if (fade < 1)
						h.element.style('opacity', Number(h.element.style('opacity')) * (0.1 + 0.9 * fade));
					else h.fadeStart = undefined;
				}
				const strength = (h.fresh ? 0.34 : 0.17) * (h.parent ? 0.45 : 1);
				h.element.style(
					'underlay-opacity',
					strength * Math.min(1, age / 120) * (1 - age / duration) ** 2
				);
			}
		});
		frame = moves.length || highlights.size ? requestAnimationFrame(draw) : undefined;
	}

	// Never let transient positions or style bypasses become layout inputs.
	function finish() {
		if (frame !== undefined) cancelAnimationFrame(frame);
		frame = undefined;
		settle();
		highlights.forEach(clear);
		highlights.clear();
	}

	function play(
		previous: PosMap | undefined,
		stable: ReadonlySet<string>,
		changed: cytoscape.NodeCollection,
		newEdges: string[]
	) {
		if (preference.matches) return;
		const now = performance.now();
		function light(element: Element, fresh: boolean) {
			if (!element.visible()) return;
			const pending = highlights.get(element.id());
			if (pending && !pending.element.removed()) {
				// Restart only the pulse. Keep any existing fade and movement on their clocks.
				pending.start = now;
				return;
			}
			if (pending) clear(pending);
			const parent = element.is(':parent');
			highlights.set(element.id(), {
				parent,
				element,
				fresh,
				start: now,
				// Parent opacity would also hide previously visible descendants.
				fadeStart: fresh && !parent ? now : undefined
			});
		}
		changed.forEach((n) => {
			if (!n.removed()) light(n, !stable.has(n.id()));
		});
		for (const id of newEdges) {
			const edge = cy.$id(id);
			if (edge.nonempty()) light(edge, true);
		}
		if (previous) {
			started = now;
			const anchors = new Map<string, Pos>();
			const leaves = cy.nodes(':visible:childless');
			leaves.forEach((node) => {
				const point = previous[node.id()];
				if (!stable.has(node.id()) || !point) return;
				node.ancestors().forEach((parent) => {
					if (!anchors.has(parent.id())) anchors.set(parent.id(), previous[parent.id()] ?? point);
				});
			});
			leaves.forEach((node) => {
				const to = { ...node.position() };
				const from = stable.has(node.id()) ? previous[node.id()] : origin(node, anchors);
				if (from && !node.grabbed() && !node.locked() && (from.x !== to.x || from.y !== to.y))
					moves.push({ node, from: { ...from }, to });
			});
		}
		if (frame !== undefined) cancelAnimationFrame(frame);
		draw(now);
	}
	preference.addEventListener('change', finish);
	cy.on('grab expandcollapse.beforecollapse expandcollapse.beforeexpand', finish);
	return {
		play,
		settle,
		finish,
		destroy() {
			finish();
			preference.removeEventListener('change', finish);
			cy.off('grab expandcollapse.beforecollapse expandcollapse.beforeexpand', finish);
		}
	};
}
