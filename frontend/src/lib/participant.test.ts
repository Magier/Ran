import { afterEach, describe, expect, it, vi } from 'vitest';

const ID_KEY = 'ran.participant.id';
function browser(storage = new Map<string, string>()) {
	vi.stubGlobal('window', {
		localStorage: {
			getItem: (key: string) => storage.get(key) ?? null,
			setItem: (key: string, value: string) => storage.set(key, value)
		}
	});
	return storage;
}

afterEach(() => {
	vi.unstubAllGlobals();
	vi.resetModules();
});

describe('browser participant labels', () => {
	it('sends REST requests over HTTP when randomUUID is unavailable and storage is empty', async () => {
		const storage = browser();
		vi.stubGlobal('crypto', { getRandomValues: crypto.getRandomValues.bind(crypto) });
		const fetchMock = vi.fn(
			async (_request: Request) =>
				new Response(JSON.stringify({ nodes: [], edges: [] }), {
					headers: { 'Content-Type': 'application/json' }
				})
		);
		vi.stubGlobal('fetch', fetchMock);
		// Node Request requires an absolute URL; browser requests use relative URLs.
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
		const request = fetchMock.mock.calls[0][0] as Request;
		const id = request.headers.get('X-Ran-Participant-Id');
		expect(id).toMatch(
			/^human-[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/
		);
		expect(storage.get(ID_KEY)).toBe(id);
		const { getBrowserParticipant } = await import('./participant.js');
		expect(getBrowserParticipant()?.id).toBe(id);
		expect(request.headers.get('X-Ran-Participant-Kind')).toBe('human');
	});
	it('does not create an identity during server rendering', async () => {
		const { participantHeaders } = await import('./participant.js');
		expect(participantHeaders()).toEqual({});
	});

	it('reuses a human ID across requests and page loads', async () => {
		const storage = browser();
		const first = await import('./participant.js');
		const headers = first.participantHeaders();
		expect(headers['X-Ran-Participant-Kind']).toBe('human');
		expect(headers['X-Ran-Participant-Id']).toMatch(/^human-/);
		expect(first.participantHeaders()).toEqual(headers);
		vi.resetModules();
		const next = await import('./participant.js');
		expect(next.participantHeaders()).toEqual(headers);
		expect(storage.get(ID_KEY)).toBe(headers['X-Ran-Participant-Id']);
	});

	it('uses a separate ID for a separate browser profile', async () => {
		browser();
		const first = (await import('./participant.js')).participantHeaders();
		vi.resetModules();
		browser();
		const second = (await import('./participant.js')).participantHeaders();
		expect(first['X-Ran-Participant-Id']).not.toBe(second['X-Ran-Participant-Id']);
	});

	it('replaces invalid stored labels', async () => {
		browser(new Map([[ID_KEY, 'bad label']]));
		const { getBrowserParticipant } = await import('./participant.js');
		expect(getBrowserParticipant()?.id).toMatch(/^human-/);
	});

	it('keeps a page-local label when storage is unavailable', async () => {
		vi.stubGlobal('window', {
			get localStorage() {
				throw new Error('blocked');
			}
		});
		const { participantHeaders } = await import('./participant.js');
		expect(participantHeaders()).toEqual(participantHeaders());
		expect(participantHeaders()['X-Ran-Participant-Kind']).toBe('human');
	});
});
