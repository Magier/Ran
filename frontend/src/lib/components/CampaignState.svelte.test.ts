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

describe('entity display names', () => {
	it('does not restore a previous campaign label when a delayed refresh finishes after reset', async () => {
		vi.useFakeTimers();
		try {
			const pod = { id: 'pod/a', kind: 'Pod', name: 'worker' };
			const graph = (): Graph => ({
				nodes: [{ ...pod, entityId: pod.id }],
				edges: [],
				rootNodeId: ''
			});
			const snapshot = (): CampaignSnapshot => ({
				entities: { [pod.id]: { ...pod } },
				entityAliases: {},
				relations: []
			});
			const campaign = new CampaignState();
			campaign.api = fakeApi(Promise.resolve(graph()), Promise.resolve(snapshot()));
			await campaign.init();
			const on = campaign.api.on as unknown as ReturnType<typeof vi.fn>;
			const handler = (name: string) => on.mock.calls.find(([event]) => event === name)![1];
			let release!: (value: Graph) => void;
			vi.mocked(campaign.api.GetGraph)
				.mockReturnValueOnce(new Promise((resolve) => (release = resolve)))
				.mockResolvedValueOnce(graph());
			vi.mocked(campaign.api.GetCampaignState)
				.mockResolvedValueOnce(snapshot())
				.mockResolvedValueOnce(snapshot());
			handler('facts-changed')({});
			await vi.runAllTimersAsync();
			expect(campaign.api.GetGraph).toHaveBeenCalledTimes(2);
			handler('entity-display-name-changed')({ entityId: pod.id, displayName: 'Old campaign' });
			expect(campaign.pods[0].displayName).toBe('Old campaign');
			await campaign.onReset();
			expect(campaign.pods[0].displayName).toBeUndefined();
			release(graph());
			await vi.runAllTimersAsync();
			expect(campaign.pods[0].displayName).toBeUndefined();
			expect(campaign.graph.nodes[0].displayName).toBeUndefined();
		} finally {
			vi.useRealTimers();
		}
	});

	it('applies rename events by canonical ID, including during snapshot loading, without refetching', async () => {
		vi.useFakeTimers();
		try {
			const pod = { id: 'pod/a', kind: 'Pod', name: 'worker' };
			const other = { ...pod, id: 'pod/b' };
			let resolveGraph!: (graph: Graph) => void;
			const graph = new Promise<Graph>((resolve) => (resolveGraph = resolve));
			const campaign = new CampaignState();
			campaign.api = fakeApi(
				graph,
				Promise.resolve({
					entities: { [pod.id]: pod, [other.id]: other },
					entityAliases: {},
					relations: []
				})
			);
			campaign.api.SetEntityDisplayName = vi.fn().mockResolvedValue(undefined);
			const initialized = campaign.init();
			await Promise.resolve();
			expect(campaign.api.GetGraph).toHaveBeenCalledOnce();
			const on = campaign.api.on as unknown as ReturnType<typeof vi.fn>;
			const notify = on.mock.calls.find(([type]) => type === 'entity-display-name-changed')![1];
			notify({ entityId: pod.id, displayName: 'First' });
			resolveGraph({
				nodes: [pod, other].map((e) => ({ ...e, id: `node-${e.id}`, entityId: e.id })),
				edges: [],
				rootNodeId: ''
			});
			await initialized;
			expect(campaign.entities[0].displayName).toBe('First');
			await campaign.renameEntity(pod.id, 'Second');
			expect(campaign.api.SetEntityDisplayName).toHaveBeenCalledWith(pod.id, 'Second');
			notify({ entityId: pod.id, displayName: 'Second' });
			expect(campaign.entities[0]).toMatchObject({ ...pod, displayName: 'Second' });
			expect(campaign.pods[0].displayName).toBe('Second');
			expect(campaign.graph.nodes.map((n) => n.displayName)).toEqual(['Second', undefined]);
			expect(campaign.entities[1].displayName).toBeUndefined();
			await vi.runAllTimersAsync();
			expect(campaign.api.GetGraph).toHaveBeenCalledOnce();
			expect(campaign.api.GetCampaignState).toHaveBeenCalledOnce();
		} finally {
			vi.useRealTimers();
		}
	});
});

describe('CampaignState initialization', () => {
	it('installs the initial snapshot before running a queued live refresh', async () => {
		vi.useFakeTimers();
		try {
			const pod = { id: 'pod/a', kind: 'Pod', name: 'Worker' };
			const graph: Graph = { nodes: [{ ...pod, entityId: pod.id }], edges: [], rootNodeId: '' };
			let release!: (value: Graph) => void;
			const campaign = new CampaignState();
			campaign.api = fakeApi(
				new Promise((resolve) => (release = resolve)),
				Promise.resolve({
					entities: { [pod.id]: pod },
					entityAliases: {},
					relations: []
				})
			);
			const initialized = campaign.init();
			await Promise.resolve();
			const on = campaign.api.on as unknown as ReturnType<typeof vi.fn>;
			const changed = on.mock.calls.find(([type]) => type === 'facts-changed')![1];
			let finishRefresh!: (value: Graph) => void;
			vi.mocked(campaign.api.GetGraph).mockReturnValueOnce(
				new Promise((resolve) => (finishRefresh = resolve))
			);
			changed({});
			changed({});
			await vi.runAllTimersAsync();
			release(graph);
			await initialized;
			expect([campaign.isReady(), campaign.entities[0]?.name]).toEqual([true, 'Worker']);
			await vi.runAllTimersAsync();
			expect(campaign.api.GetGraph).toHaveBeenCalledTimes(2);
			finishRefresh(graph);
			await vi.runAllTimersAsync();
		} finally {
			vi.useRealTimers();
		}
	});

	it('does not become ready before graph and campaign state form one snapshot', async () => {
		let resolveGraph!: (graph: Graph) => void;
		const graphPromise = new Promise<Graph>((resolve) => {
			resolveGraph = resolve;
		});
		const snapshot = Promise.resolve({
			entities: {
				'c2/ran': { id: 'c2/ran', name: 'Ran', kind: 'C2' }
			},
			entityAliases: { 'c2/old': 'c2/ran' },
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
		expect(campaign.entityAliases).toEqual({ 'c2/old': 'c2/ran' });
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
