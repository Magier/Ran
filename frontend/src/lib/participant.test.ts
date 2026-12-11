import { afterEach, describe, expect, it, vi } from 'vitest';

const ID_KEY = 'ran.participant.id';
const human = { id: 'profile-1', name: 'Alex', kind: 'human' as const };
const agent = { id: 'profile-2', name: 'Alex', kind: 'agent' as const };
function browser(storage = new Map<string, string>()) {
	vi.stubGlobal('window', {
		localStorage: {
			getItem: (key: string) => storage.get(key) ?? null,
			setItem: (key: string, value: string) => storage.set(key, value),
			removeItem: (key: string) => storage.delete(key)
		}
	});
	return storage;
}
function mockProfiles() {
	const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
		const url = input instanceof Request ? input.url : String(input);
		return new Response(
			JSON.stringify(
				url.endsWith('/api/participants')
					? init?.method === 'POST'
						? agent
						: [human, agent]
					: { nodes: [], edges: [] }
			),
			{ headers: { 'Content-Type': 'application/json' } }
		);
	});
	vi.stubGlobal('fetch', fetchMock);
	return fetchMock;
}
afterEach(() => {
	vi.unstubAllGlobals();
	vi.resetModules();
});

describe('server-managed participant selection', () => {
	it('persists a stable viewer token across page module reloads', async () => {
		const storage = new Map<string, string>();
		vi.stubGlobal('window', {
			sessionStorage: {
				getItem: (key: string) => storage.get(key),
				setItem: (key: string, value: string) => storage.set(key, value)
			}
		});
		const first = await import('./participant.js');
		const token = first.getViewerToken();
		expect(storage.get('ran.viewer.token')).toBe(token);
		vi.resetModules();
		const next = await import('./participant.js');
		expect(next.getViewerToken()).toBe(token);
	});
	it('keeps a page-local viewer token when session storage is blocked', async () => {
		vi.stubGlobal('window', {
			get sessionStorage() {
				throw new Error('blocked');
			}
		});
		const module = await import('./participant.js');
		expect(module.getViewerToken()).toBe(module.getViewerToken());
	});

	it('stays unidentified with empty storage and creates no identity', async () => {
		const storage = browser();
		const fetchMock = mockProfiles();
		const module = await import('./participant.js');
		expect(module.getBrowserParticipant()).toBeUndefined();
		await module.initializeParticipants();
		expect(module.participantHeaders()).toEqual({});
		expect(storage.size).toBe(0);
		expect(fetchMock).toHaveBeenCalledExactlyOnceWith('/api/participants');
	});
	it('persists selection by ID, resolves it on reload, and keeps names distinct', async () => {
		const storage = browser();
		mockProfiles();
		const first = await import('./participant.js');
		first.selectBrowserParticipant(agent);
		expect(storage.get(ID_KEY)).toBe(agent.id);
		vi.resetModules();
		const next = await import('./participant.js');
		expect(next.getBrowserParticipant()).toBeUndefined();
		await next.initializeParticipants();
		expect(next.getBrowserParticipant()).toEqual(agent);
		next.selectBrowserParticipant(human);
		expect(next.getBrowserParticipant()).toEqual(human);
		expect(next.participantHeaders()).toEqual({ 'X-Ran-Participant-Id': human.id });
	});
	it('clears unknown legacy IDs using an unattributed bootstrap request', async () => {
		const storage = browser(new Map([[ID_KEY, 'human-legacy-browser-id']]));
		const fetchMock = mockProfiles();
		const module = await import('./participant.js');
		await module.initializeParticipants();
		expect(module.getBrowserParticipant()).toBeUndefined();
		expect(storage.has(ID_KEY)).toBe(false);
		expect(fetchMock).toHaveBeenCalledExactlyOnceWith('/api/participants');
	});
	it('creates profiles without attribution and selects only explicitly', async () => {
		browser();
		const fetchMock = mockProfiles();
		const module = await import('./participant.js');
		const profile = await module.createParticipant('Alex', 'agent');
		expect(profile).toEqual(agent);
		expect(module.getBrowserParticipant()).toBeUndefined();
		expect(fetchMock).toHaveBeenCalledWith('/api/participants', {
			method: 'POST',
			headers: { 'Content-Type': 'application/json' },
			body: JSON.stringify({ name: 'Alex', kind: 'agent' })
		});
	});
	it.each([true, false])(
		'sends only the selected ID in real REST requests (selected=%s)',
		async (selected) => {
			browser(selected ? new Map([[ID_KEY, agent.id]]) : new Map());
			const fetchMock = mockProfiles();
			const NativeRequest = Request;
			vi.stubGlobal(
				'Request',
				class extends NativeRequest {
					constructor(input: RequestInfo | URL, init?: RequestInit) {
						super(typeof input === 'string' ? new URL(input, 'http://localhost') : input, init);
					}
				}
			);
			const { RanAPI } = await import('./ran_api.js');
			await new RanAPI().GetGraph();
			const request = fetchMock.mock.calls.find(
				([input]) => input instanceof Request
			)?.[0] as Request;
			expect(request.headers.get('X-Ran-Participant-Id')).toBe(selected ? agent.id : null);
			expect(request.headers.get('X-Ran-Participant-Kind')).toBeNull();
			expect(request.headers.get('X-Ran-Participant-Name')).toBeNull();
		}
	);
	it('copies selected snapshots and allows unidentified selection', async () => {
		const storage = browser();
		const module = await import('./participant.js');
		module.selectBrowserParticipant(human);
		const snapshot = module.getBrowserParticipant()!;
		module.selectBrowserParticipant(agent);
		expect(snapshot).toEqual(human);
		module.selectBrowserParticipant(undefined);
		expect(module.participantHeaders()).toEqual({});
		expect(storage.has(ID_KEY)).toBe(false);
	});
	it('keeps explicit page selection when local storage is blocked', async () => {
		vi.stubGlobal('window', {
			get localStorage() {
				throw new Error('blocked');
			}
		});
		mockProfiles();
		const module = await import('./participant.js');
		module.selectBrowserParticipant(agent);
		await module.initializeParticipants();
		expect(module.getBrowserParticipant()).toEqual(agent);
		module.selectBrowserParticipant(undefined);
		expect(module.participantHeaders()).toEqual({});
	});
	it('restores the saved selection when a newer refresh fails first', async () => {
		browser(new Map([[ID_KEY, agent.id]]));
		let finishBootstrap!: (response: Response) => void;
		const fetchMock = mockProfiles();
		fetchMock.mockImplementationOnce(
			() =>
				new Promise<Response>((resolve) => {
					finishBootstrap = resolve;
				})
		);
		fetchMock.mockRejectedValueOnce(new Error('refresh failed'));
		const module = await import('./participant.js');
		const bootstrap = module.initializeParticipants();
		await expect(module.loadParticipants()).rejects.toThrow('refresh failed');
		finishBootstrap(new Response(JSON.stringify([human, agent])));
		await bootstrap;
		expect(module.getBrowserParticipant()).toEqual(agent);
		expect(module.participantHeaders()).toEqual({ 'X-Ran-Participant-Id': agent.id });
		// The successful bootstrap stays cached; no further fetch is needed.
		await module.initializeParticipants();
		expect(fetchMock).toHaveBeenCalledTimes(2);
	});

	it('retries initialization after a failed bootstrap', async () => {
		browser(new Map([[ID_KEY, human.id]]));
		const fetchMock = mockProfiles();
		fetchMock.mockRejectedValueOnce(new Error('offline'));
		const module = await import('./participant.js');
		await expect(module.initializeParticipants()).rejects.toThrow('offline');
		await module.initializeParticipants();
		expect(module.getBrowserParticipant()).toEqual(human);
	});
	it('keeps a newly created selection when an older bootstrap finishes last', async () => {
		const storage = browser();
		let finishBootstrap!: (response: Response) => void;
		const fetchMock = mockProfiles();
		fetchMock.mockImplementationOnce(
			() =>
				new Promise<Response>((resolve) => {
					finishBootstrap = resolve;
				})
		);
		const module = await import('./participant.js');
		const bootstrap = module.initializeParticipants();
		await module.loadParticipants();
		const created = await module.createParticipant('Alex', 'agent');
		module.selectBrowserParticipant(created);
		finishBootstrap(new Response(JSON.stringify([human])));
		await bootstrap;
		expect(module.getBrowserParticipant()).toEqual(agent);
		expect(storage.get(ID_KEY)).toBe(agent.id);
		expect(module.participantHeaders()).toEqual({ 'X-Ran-Participant-Id': agent.id });
	});
	it.each([human, undefined])(
		'preserves an explicit selection made during a fetch: %s',
		async (selection) => {
			const storage = browser(new Map([[ID_KEY, agent.id]]));
			let finishLoad!: (response: Response) => void;
			vi.stubGlobal(
				'fetch',
				() =>
					new Promise<Response>((resolve) => {
						finishLoad = resolve;
					})
			);
			const module = await import('./participant.js');
			const load = module.loadParticipants();
			module.selectBrowserParticipant(selection);
			finishLoad(new Response(JSON.stringify([agent])));
			await load;
			expect(module.getBrowserParticipant()).toEqual(selection);
			expect(storage.get(ID_KEY)).toBe(selection?.id);
		}
	);
	it('treats the tab token and current profile as own, and expires switched-away identities', async () => {
		vi.useFakeTimers();
		browser();
		mockProfiles();
		const module = await import('./participant.js');
		const anonymous = module.getViewerToken();
		expect(module.isOwnViewerId(`a:${anonymous}`)).toBe(true);
		expect(module.isOwnViewerId('p:other')).toBe(false);
		module.selectBrowserParticipant(human);
		expect(module.isOwnViewerId(`p:${human.id}`)).toBe(true);
		// A switched-away identity stays own while the server keeps it in grace...
		module.selectBrowserParticipant(agent);
		expect(module.isOwnViewerId(`p:${human.id}`)).toBe(true);
		expect(module.isOwnViewerId(`p:${agent.id}`)).toBe(true);
		// ...but another client presenting the same profile becomes visible after it.
		vi.setSystemTime(Date.now() + 16_000);
		expect(module.isOwnViewerId(`p:${human.id}`)).toBe(false);
		expect(module.isOwnViewerId(`p:${agent.id}`)).toBe(true);
		expect(module.isOwnViewerId(`a:${anonymous}`)).toBe(true);
		// Selecting the profile again makes it own again.
		module.selectBrowserParticipant(human);
		expect(module.isOwnViewerId(`p:${human.id}`)).toBe(true);
	});
	it('notifies selection listeners on manual and restored selections', async () => {
		browser();
		mockProfiles();
		const module = await import('./participant.js');
		const seen: ({ id: string; name?: string; kind: 'human' | 'agent' } | undefined)[] = [];
		const unsubscribe = module.onParticipantSelectionChange((participant) =>
			seen.push(participant)
		);
		module.selectBrowserParticipant(human);
		module.selectBrowserParticipant(undefined);
		unsubscribe();
		module.selectBrowserParticipant(human);
		expect(seen).toEqual([human, undefined]);
	});

	it('has no identity during server rendering', async () => {
		const { participantHeaders } = await import('./participant.js');
		expect(participantHeaders()).toEqual({});
	});
});
