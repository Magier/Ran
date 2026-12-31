import { afterEach, describe, expect, it, vi } from 'vitest';
import { getRanAPI, RanAPI } from './ran_api';

class FakeEventSource {
	static readonly CONNECTING = 0;
	static readonly OPEN = 1;
	static readonly CLOSED = 2;
	static instances: FakeEventSource[] = [];

	readyState = FakeEventSource.CONNECTING;
	onopen: ((event: Event) => void) | null = null;
	onmessage: ((event: MessageEvent) => void) | null = null;
	onerror: ((event: Event) => void) | null = null;
	listeners = new Set<string>();

	constructor(readonly url: string) {
		FakeEventSource.instances.push(this);
	}

	addEventListener(type: string) {
		this.listeners.add(type);
	}

	close() {
		this.readyState = FakeEventSource.CLOSED;
	}

	open() {
		this.readyState = FakeEventSource.OPEN;
		this.onopen?.(new Event('open'));
	}

	fail() {
		this.readyState = FakeEventSource.CONNECTING;
		this.onerror?.(new Event('error'));
	}
}

afterEach(() => {
	vi.useRealTimers();
	vi.unstubAllGlobals();
	FakeEventSource.instances = [];
});

describe('RanAPI event subscriptions', () => {
	it('switches SSE presence when a restored profile changes the identity', async () => {
		vi.stubGlobal('EventSource', FakeEventSource);
		const storage = new Map([['ran.participant.id', 'two']]);
		vi.stubGlobal('window', {
			location: { href: 'http://localhost/' },
			sessionStorage: { getItem: () => null, setItem: () => {} },
			localStorage: {
				getItem: (key: string) => storage.get(key) ?? null,
				setItem: (key: string, value: string) => storage.set(key, value),
				removeItem: (key: string) => storage.delete(key)
			}
		});
		// Bootstrap fails: the stream connects anonymously.
		const fetchMock = vi.fn(async (_input: RequestInfo | URL): Promise<Response> => {
			throw new Error('profiles unreachable');
		});
		vi.stubGlobal('fetch', fetchMock);
		const api = getRanAPI();
		const connecting = api.connect();
		await new Promise((resolve) => setTimeout(resolve));
		const first = FakeEventSource.instances[0];
		first.open();
		await connecting;
		expect(new URL(first.url, 'http://localhost').searchParams.has('participant')).toBe(false);

		// The REST middleware retries initialization and restores the saved profile.
		fetchMock.mockImplementation(async (input: RequestInfo | URL) => {
			const url = input instanceof Request ? input.url : String(input);
			return new Response(
				JSON.stringify(
					url.endsWith('/api/participants') ? [{ id: 'two', name: 'Alex', kind: 'human' }] : []
				),
				{ headers: { 'Content-Type': 'application/json' } }
			);
		});
		const { initializeParticipants } = await import('./participant.js');
		await initializeParticipants();
		const second = FakeEventSource.instances[1];
		expect(second).toBeDefined();
		expect(first.readyState).toBe(FakeEventSource.CLOSED);
		expect(new URL(second.url, 'http://localhost').searchParams.get('participant')).toBe('two');
		api.disconnect();
	});

	it('still connects when the profile bootstrap fails and switches on later selection', async () => {
		vi.stubGlobal('EventSource', FakeEventSource);
		vi.stubGlobal('window', {
			location: { href: 'http://localhost/' },
			sessionStorage: { getItem: () => null, setItem: () => {} }
		});
		vi.stubGlobal(
			'fetch',
			vi.fn(() => Promise.reject(new Error('profiles unreachable')))
		);
		const participantModule = await import('./participant.js');
		participantModule.selectBrowserParticipant(undefined);
		const api = new RanAPI();
		const connecting = api.connect();
		// The rejected profile bootstrap is awaited before the stream connects.
		await new Promise((resolve) => setTimeout(resolve));
		const first = FakeEventSource.instances[0];
		first.open();
		await connecting;
		const firstUrl = new URL(first.url, 'http://localhost');
		expect(firstUrl.searchParams.has('participant')).toBe(false);
		expect(firstUrl.searchParams.get('viewer')).toBeTruthy();

		const { selectBrowserParticipant } = await import('./participant.js');
		selectBrowserParticipant({ id: 'one', name: 'Alex', kind: 'human' });
		api.refreshViewerIdentity();
		const second = FakeEventSource.instances[1];
		expect(first.readyState).toBe(FakeEventSource.CLOSED);
		expect(new URL(second.url, 'http://localhost').searchParams.get('participant')).toBe('one');
		api.disconnect();
	});

	it('reconnects presence with the selected identity while retaining the viewer token', async () => {
		vi.stubGlobal('EventSource', FakeEventSource);
		const { selectBrowserParticipant } = await import('./participant.js');
		selectBrowserParticipant({ id: 'one', name: 'Alex', kind: 'human' });
		const api = new RanAPI();
		const connecting = api.connect();
		const first = FakeEventSource.instances[0];
		first.open();
		await connecting;
		const firstUrl = new URL(first.url, 'http://localhost');
		expect(firstUrl.searchParams.get('participant')).toBe('one');
		selectBrowserParticipant({ id: 'two', name: 'Alex', kind: 'agent' });
		api.refreshViewerIdentity();
		const second = FakeEventSource.instances[1];
		const secondUrl = new URL(second.url, 'http://localhost');
		expect(first.readyState).toBe(FakeEventSource.CLOSED);
		expect(secondUrl.searchParams.get('participant')).toBe('two');
		expect(secondUrl.searchParams.get('viewer')).toBe(firstUrl.searchParams.get('viewer'));
		selectBrowserParticipant(undefined);
		api.refreshViewerIdentity();
		expect(
			new URL(FakeEventSource.instances[2].url, 'http://localhost').searchParams.has('participant')
		).toBe(false);
		api.disconnect();
	});

	function deliver(api: RanAPI, type: string, data: unknown) {
		const testApi = api as unknown as {
			handleSSEMessage(event: MessageEvent): void;
		};
		testApi.handleSSEMessage(
			new MessageEvent(type, {
				data: JSON.stringify({ type, data })
			})
		);
	}

	it('notifies listeners when the backend connection changes state', () => {
		const api = new RanAPI();
		const statefulApi = api as unknown as {
			setConnectionState(state: 'connecting' | 'connected' | 'disconnected'): void;
		};
		const listener = vi.fn();
		const unsubscribe = api.onConnectionStateChange(listener);

		expect(listener).toHaveBeenLastCalledWith('connecting');

		statefulApi.setConnectionState('disconnected');
		statefulApi.setConnectionState('connected');

		expect(listener.mock.calls).toEqual([['connecting'], ['disconnected'], ['connected']]);

		unsubscribe();
		statefulApi.setConnectionState('disconnected');
		expect(listener).toHaveBeenCalledTimes(3);
	});

	it('keeps independent handlers for the same event type', () => {
		const api = new RanAPI();
		const first = vi.fn();
		const second = vi.fn();
		api.on('ttp-executed', first);
		api.on('ttp-executed', second);

		deliver(api, 'ttp-executed', { cmdId: 'cmd-1' });

		expect(first).toHaveBeenCalledWith({ cmdId: 'cmd-1' });
		expect(second).toHaveBeenCalledWith({ cmdId: 'cmd-1' });

		api.off('ttp-executed', first);
		deliver(api, 'ttp-executed', { cmdId: 'cmd-2' });

		expect(first).toHaveBeenCalledTimes(1);
		expect(second).toHaveBeenLastCalledWith({ cmdId: 'cmd-2' });
	});

	it('replaces a stuck EventSource and reattaches named listeners', async () => {
		vi.useFakeTimers();
		vi.stubGlobal('EventSource', FakeEventSource);
		const api = new RanAPI();
		const states: string[] = [];
		api.onConnectionStateChange((state) => states.push(state));
		api.on('ttp-executed', vi.fn());

		const initialConnection = api.connect('/events');
		const first = FakeEventSource.instances[0];
		first.open();
		await initialConnection;
		expect(first.listeners.has('ttp-executed')).toBe(true);

		first.fail();
		expect(states.at(-1)).toBe('disconnected');
		await vi.advanceTimersByTimeAsync(1_000);

		const replacement = FakeEventSource.instances[1];
		expect(first.readyState).toBe(FakeEventSource.CLOSED);
		expect(new URL(replacement.url, 'http://localhost').pathname).toBe('/events');
		expect(new URL(replacement.url, 'http://localhost').searchParams.get('viewer')).toMatch(
			/^[0-9a-f-]{36}$/
		);
		replacement.open();

		expect(replacement.listeners.has('ttp-executed')).toBe(true);
		expect(states.at(-1)).toBe('connected');
	});
});

describe('Attack Flow export', () => {
	it.each([
		[204, 'No eligible executions to export.'],
		[400, 'Invalid Attack Flow export parameters.'],
		[500, 'Could not download MITRE Attack Flow.']
	] as const)('reports HTTP %s correctly', async (status, message) => {
		// Node's Request needs an absolute base for the browser's relative URLs.
		vi.stubGlobal(
			'Request',
			class extends Request {
				constructor(input: RequestInfo | URL, init?: RequestInit) {
					super(typeof input === 'string' ? new URL(input, 'http://localhost') : input, init);
				}
			}
		);
		vi.stubGlobal(
			'fetch',
			vi.fn(async () => new Response(null, { status }))
		);
		const api = new RanAPI();
		await expect(api.ExportAttackFlow('redacted-commands')).rejects.toThrow(message);
	});
});
