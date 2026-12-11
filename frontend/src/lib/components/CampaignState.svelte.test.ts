import { describe, expect, it, vi } from 'vitest';
import type { CampaignState as CampaignSnapshot, Graph } from '#lib/api/index.js';
import type { RanAPI } from '#lib/ran_api.js';
import { CampaignState, executionFailureMessage } from './CampaignState.svelte';

function fakeApi(graph: Promise<Graph>, snapshot: Promise<CampaignSnapshot>): RanAPI {
	return {
		on: vi.fn(() => vi.fn()),
		onConnectionStateChange: vi.fn(() => vi.fn()),
		connect: vi.fn().mockResolvedValue(undefined),
		GetUiConfig: vi.fn().mockResolvedValue({ namespaces: { defaultVisible: true, rules: [] } }),
		GetKubetierCatalog: vi.fn().mockResolvedValue(null),
		GetArmory: vi.fn().mockResolvedValue([]),
		GetGraph: vi.fn(() => graph),
		GetCampaignState: vi.fn(() => snapshot)
	} as unknown as RanAPI;
}

describe('executionFailureMessage', () => {
	it('shows the runtime error without classifier wording', () => {
		expect(
			executionFailureMessage(
				"unclassified failure: nsenter: reassociate to namespace 'ns/ipc' failed: Operation not permitted"
			)
		).toBe("nsenter: reassociate to namespace 'ns/ipc' failed: Operation not permitted");
	});

	it('keeps known failure details unchanged', () => {
		expect(executionFailureMessage('access denied by RBAC or runtime policy')).toBe(
			'access denied by RBAC or runtime policy'
		);
	});
});

describe('viewer presence tracking', () => {
	it('keeps the full roster while own identities stay out of the rows', async () => {
		const graph = Promise.resolve({ nodes: [], edges: [], rootNodeId: '' });
		const snapshot = Promise.resolve({
			entities: {},
			entityAliases: {},
			relations: []
		} satisfies CampaignSnapshot);
		const campaign = new CampaignState();
		campaign.api = fakeApi(graph, snapshot);
		const { selectBrowserParticipant } = await import('#lib/participant.js');
		selectBrowserParticipant({ id: 'own-profile', name: 'Me', kind: 'human' });

		await campaign.init();

		const on = campaign.api.on as unknown as ReturnType<typeof vi.fn>;
		const handlerFor = (type: string) =>
			on.mock.calls.find(([event]) => event === type)?.[1] as (data: unknown) => void;
		const viewers = handlerFor('viewers');
		const joined = handlerFor('viewer-joined');
		const left = handlerFor('viewer-left');
		expect([viewers, joined, left].every(Boolean)).toBe(true);

		viewers({
			viewers: [
				{ viewerId: 'p:own-profile', label: 'Me' },
				{ viewerId: 'a:tab-token', label: 'Anonymous 1' },
				{ viewerId: 'p:other', label: 'Other' }
			]
		});
		const { timeline } = await import('#lib/stores/timelineStore.svelte.js');
		// The roster retains own entries too: visibility is recomputed downstream.
		expect(Object.values(timeline.viewers).map((v) => v.viewerId)).toEqual([
			'p:own-profile',
			'a:tab-token',
			'p:other'
		]);

		joined({ viewerId: 'p:own-profile', label: 'Me' });
		joined({ viewerId: 'a:another-tab', label: 'Anonymous 2' });
		left({ viewerId: 'p:own-profile', label: 'Me' });
		const rows = timeline.topEntries.filter(
			(entry) => entry.kind === 'viewer-joined' || entry.kind === 'viewer-left'
		);
		expect(rows.map((entry) => entry.kind)).toEqual(['viewer-joined']);
		if (rows[0].kind === 'viewer-joined') expect(rows[0].viewer.viewerId).toBe('a:another-tab');
		// Own join/leave updated the roster without adding rows.
		expect(timeline.viewers['a:another-tab']).toBeDefined();
		expect(timeline.viewers['p:own-profile']).toBeUndefined();

		selectBrowserParticipant(undefined);
		timeline.clear();
	});
});

describe('CampaignState initialization', () => {
	it('does not become ready before graph and campaign state form one snapshot', async () => {
		let resolveGraph!: (graph: Graph) => void;
		const graphPromise = new Promise<Graph>((resolve) => {
			resolveGraph = resolve;
		});
		const snapshot = Promise.resolve({
			entities: {
				'c2/ran': { id: 'c2/ran', name: 'Ran', kind: 'C2' }
			},
			entityAliases: {},
			relations: []
		} satisfies CampaignSnapshot);
		const campaign = new CampaignState();
		campaign.api = fakeApi(graphPromise, snapshot);

		const initialized = campaign.init();
		await snapshot;
		await Promise.resolve();

		expect(campaign.isReady()).toBe(false);
		expect(campaign.graph).toEqual({ nodes: [], edges: [], rootNodeId: '' });

		resolveGraph({ nodes: [], edges: [], rootNodeId: 'c2/ran' });
		await initialized;

		expect(campaign.isReady()).toBe(true);
		expect(campaign.entities.map((entity) => entity.id)).toEqual(['c2/ran']);
	});

	it('treats an empty campaign snapshot as loaded', async () => {
		const graph = Promise.resolve({ nodes: [], edges: [], rootNodeId: '' });
		const snapshot = Promise.resolve({
			entities: {},
			entityAliases: {},
			relations: []
		} satisfies CampaignSnapshot);
		const campaign = new CampaignState();
		campaign.api = fakeApi(graph, snapshot);

		await campaign.init();

		expect(campaign.isReady()).toBe(true);
	});
});
