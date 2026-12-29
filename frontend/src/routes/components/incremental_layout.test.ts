import { expect, it } from 'vitest';
import { collisionMoves, growthGroups } from './incremental_layout';

it('moves only unpinned neighbors covered by an expansion by the smallest clear distance', () => {
	const items = [
		{ id: 'expanded', box: { x1: 0, y1: 0, x2: 20, y2: 20 }, pinned: false },
		{ id: 'neighbor', box: { x1: 19, y1: 0, x2: 30, y2: 10 }, pinned: false },
		{ id: 'pin', box: { x1: -5, y1: 0, x2: 1, y2: 10 }, pinned: true },
		{ id: 'far', box: { x1: 60, y1: 0, x2: 70, y2: 10 }, pinned: false }
	];
	expect(collisionMoves(items, { x: 2, y: 2 }, 'expanded')).toEqual(
		new Map([['neighbor', { x: 3, y: 0 }]])
	);
});

it('plans nested wrappers before their siblings and projects links onto the new boundary', () => {
	const groups = growthGroups(
		new Map([
			['pod', 'ns'],
			['ns', 'cluster'],
			['new', 'cluster'],
			['cluster', undefined],
			['service', undefined]
		]),
		[{ source: 'pod', target: 'service' }],
		new Set(['pod', 'service'])
	);
	expect(groups.map((group) => group.parent)).toEqual(['ns', 'cluster', undefined]);
	expect(groups[1].obstacles).toEqual(['service']);
	expect(groups[2].wrappers).toEqual([{ id: 'cluster', children: ['pod'] }]);
	expect(groups[2].links).toEqual([{ source: 'cluster', target: 'service' }]);
});
