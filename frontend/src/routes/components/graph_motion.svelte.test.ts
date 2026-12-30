import { afterEach, expect, it, vi } from 'vitest';
import cytoscape from 'cytoscape';
import { graphMotion } from './graph_motion';

afterEach(() => vi.restoreAllMocks());

function fixture(reduced = false) {
	const cy = cytoscape({
		headless: true,
		styleEnabled: true,
		layout: { name: 'preset' },
		elements: [
			{ data: { id: 'ns' } },
			{ data: { id: 'pod', parent: 'ns' }, position: { x: 10, y: 15 }, selected: true },
			{ data: { id: 'svc', parent: 'ns' }, position: { x: 130, y: 15 } },
			{ data: { id: 'neighbor' }, position: { x: 220, y: 15 } },
			{ data: { id: 'edge', source: 'pod', target: 'svc' } }
		]
	});
	const media = Object.assign(new EventTarget(), {
		matches: reduced,
		media: '(prefers-reduced-motion: reduce)',
		onchange: null,
		addListener: vi.fn(),
		removeListener: vi.fn()
	});
	vi.spyOn(window, 'matchMedia').mockReturnValue(media);
	let next: FrameRequestCallback | undefined;
	vi.spyOn(window, 'requestAnimationFrame').mockImplementation((fn) => {
		next = fn;
		return 42;
	});
	vi.spyOn(window, 'cancelAnimationFrame').mockImplementation(() => {
		next = undefined;
	});
	const clock = vi.spyOn(performance, 'now').mockReturnValue(0);
	const motion = graphMotion(cy);
	const play = () =>
		motion.play(
			{ pod: { x: 10, y: 15 }, neighbor: { x: 110, y: 15 } },
			new Set(['pod', 'neighbor']),
			cy.nodes().not('#neighbor'),
			['edge']
		);
	const tick = (ms: number) => {
		clock.mockReturnValue(ms);
		const fn = next;
		next = undefined;
		fn?.(ms);
	};
	return { cy, play, tick, motion, media, scheduled: () => !!next };
}

it('grows a wrapper around a selected node, moves only displaced neighbors and clears temporary styles', () => {
	const { cy, play, tick, motion, scheduled } = fixture();
	const pod = cy.$id('pod'),
		neighbor = cy.$id('neighbor'),
		svc = cy.$id('svc'),
		edge = cy.$id('edge');
	const finalWidth = cy.$id('ns').width();
	play();
	expect(neighbor.position().x).toBe(110);
	expect(svc.position().x).toBe(10);
	expect(cy.$id('ns').width()).toBeLessThan(finalWidth);
	tick(120);
	expect(neighbor.position().x).toBeGreaterThan(110);
	expect(neighbor.position().x).toBeLessThan(220);
	expect(pod.position()).toEqual({ x: 10, y: 15 });
	expect(pod.selected()).toBe(true);
	expect(pod.effectiveOpacity()).toBe(1);
	expect(Number(svc.style('opacity'))).toBeLessThan(1);
	expect(Number(edge.style('underlay-opacity'))).toBeGreaterThan(0);
	expect(Number(pod.style('underlay-opacity'))).toBeGreaterThan(0);
	tick(300);
	expect(neighbor.position().x).toBe(220);
	expect(svc.position().x).toBe(130);
	expect(cy.$id('ns').width()).toBe(finalWidth);
	tick(900);
	expect(Number(pod.style('underlay-opacity'))).toBe(0);
	expect(Number(svc.style('underlay-opacity'))).toBeGreaterThan(0);
	tick(2100);
	expect(Number(edge.style('underlay-opacity'))).toBe(0);
	expect(Number(svc.style('opacity'))).toBe(1);
	expect(scheduled()).toBe(false);
	motion.destroy();
	cy.destroy();
});

it('settles before interaction and never writes over a later drag', () => {
	const { cy, play, tick, motion, scheduled } = fixture();
	play();
	tick(60);
	cy.$id('pod').emit('grab');
	expect(scheduled()).toBe(false);
	const neighbor = cy.$id('neighbor');
	expect(neighbor.position().x).toBe(220);
	neighbor.position({ x: 77, y: 42 });
	tick(500);
	expect(neighbor.position()).toEqual({ x: 77, y: 42 });
	expect(Number(cy.$id('edge').style('opacity'))).toBe(1);
	motion.destroy();
	cy.destroy();
});

it('leaves settled coordinates and styles untouched for reduced motion', () => {
	const { cy, play, motion, scheduled } = fixture(true);
	play();
	expect(scheduled()).toBe(false);
	expect(cy.$id('neighbor').position().x).toBe(220);
	expect(Number(cy.$id('svc').style('opacity'))).toBe(1);
	motion.destroy();
	cy.destroy();
});

it('settles before the next snapshot without cutting the discovery highlight short', () => {
	const { cy, play, tick, motion, scheduled } = fixture();
	play();
	tick(100);
	motion.settle();
	expect(cy.$id('svc').position().x).toBe(130);
	expect(Number(cy.$id('svc').style('underlay-opacity'))).toBeGreaterThan(0);
	motion.destroy();
	expect(scheduled()).toBe(false);
	expect(Number(cy.$id('svc').style('opacity'))).toBe(1);
	expect(Number(cy.$id('edge').style('underlay-opacity'))).toBe(0);
	cy.destroy();
});

it('renews an update pulse without rewinding an active move or fading an existing node', () => {
	const { cy, play, tick, motion } = fixture();
	play();
	const pod = cy.$id('pod');
	const update = () => motion.play(undefined, new Set(['pod']), cy.nodes('#pod'), []);
	tick(100);
	const x = cy.$id('neighbor').position().x;
	update();
	expect(cy.$id('neighbor').position().x).toBe(x);
	tick(400);
	expect(cy.$id('neighbor').position().x).toBe(220);
	update();
	tick(1100);
	expect(Number(pod.style('underlay-opacity'))).toBeGreaterThan(0);
	expect(pod.effectiveOpacity()).toBe(1);
	tick(1300);
	expect(Number(pod.style('underlay-opacity'))).toBe(0);
	motion.destroy();
	cy.destroy();
});

it('uses current dimming during a fade and restores stylesheet control', () => {
	const { cy, play, tick, motion } = fixture();
	const svc = cy.$id('svc');
	cy.style().selector('.dim').style('opacity', 0.4).update();
	play();
	tick(50);
	svc.addClass('dim');
	tick(190);
	expect(Number(svc.style('opacity'))).toBeLessThan(0.4);
	expect(Number(svc.style('opacity'))).toBeGreaterThan(0.3);
	tick(300);
	expect(Number(svc.style('opacity'))).toBe(0.4);
	svc.removeClass('dim');
	expect(Number(svc.style('opacity'))).toBe(1);
	motion.destroy();
	cy.destroy();
});

it.each(['grab', 'expandcollapse.beforeexpand', 'expandcollapse.beforecollapse'])(
	'cleans up a highlight-only update on %s',
	(event) => {
		const { cy, motion, tick, scheduled } = fixture();
		motion.play(undefined, new Set(['pod']), cy.nodes('#pod'), []);
		tick(150);
		expect(Number(cy.$id('pod').style('underlay-opacity'))).toBeGreaterThan(0);
		cy.$id('ns').emit(event);
		expect(scheduled()).toBe(false);
		expect(Number(cy.$id('pod').style('underlay-opacity'))).toBe(0);
		motion.destroy();
		cy.destroy();
	}
);

it.each(['destroy', 'reduced motion', 'long frame'])(
	'settles pending movement and clears styles on %s',
	(reason) => {
		const { cy, play, motion, tick, scheduled, media } = fixture();
		const detach = vi.spyOn(media, 'removeEventListener');
		play();
		tick(80);
		if (reason === 'destroy') motion.destroy();
		else if (reason === 'long frame') tick(60000);
		else {
			media.matches = true;
			media.dispatchEvent(new Event('change'));
			play();
		}
		expect(scheduled()).toBe(false);
		expect(cy.$id('neighbor').position().x).toBe(220);
		expect(Number(cy.$id('svc').style('opacity'))).toBe(1);
		expect(Number(cy.$id('edge').style('underlay-opacity'))).toBe(0);
		if (reason !== 'destroy') motion.destroy();
		expect(detach).toHaveBeenCalledWith('change', motion.finish);
		cy.destroy();
	}
);

it('can clean up after the first frame fails to schedule', () => {
	const { cy, play, motion } = fixture();
	vi.mocked(window.requestAnimationFrame).mockImplementationOnce(() => {
		throw new Error('frame unavailable');
	});
	expect(play).toThrow('frame unavailable');
	motion.destroy();
	expect(cy.$id('neighbor').position().x).toBe(220);
	expect(Number(cy.$id('svc').style('opacity'))).toBe(1);
	cy.destroy();
});
