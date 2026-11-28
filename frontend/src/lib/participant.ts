/** Browser-local, caller-supplied attribution. This is not authentication. */
export type Participant = { id: string; kind: 'human' | 'agent' };

const STORAGE_KEY = 'ran.participant.id';
const VALID_ID = /^[A-Za-z0-9._:@-]{1,128}$/;
let browserParticipant: Participant | undefined;

function participantUuid(): string {
	// getRandomValues is available over HTTP; randomUUID requires a secure context.
	const bytes = crypto.getRandomValues(new Uint8Array(16));
	bytes[6] = (bytes[6] & 0x0f) | 0x40;
	bytes[8] = (bytes[8] & 0x3f) | 0x80;
	const hex = Array.from(bytes, (byte) => byte.toString(16).padStart(2, '0')).join('');
	return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`;
}

export function getBrowserParticipant(): Participant | undefined {
	if (typeof window === 'undefined') return undefined;
	if (browserParticipant) return browserParticipant;
	let id: string | null = null;
	try {
		id = window.localStorage.getItem(STORAGE_KEY);
	} catch {
		// Restricted storage still allows a page-local identity.
	}
	if (!id || !VALID_ID.test(id)) {
		id = `human-${participantUuid()}`;
		try {
			window.localStorage.setItem(STORAGE_KEY, id);
		} catch {
			// The identity lasts until this page reloads when storage is unavailable.
		}
	}
	browserParticipant = { id, kind: 'human' };
	return browserParticipant;
}

export function participantHeaders(): Record<string, string> {
	const participant = getBrowserParticipant();
	return participant
		? { 'X-Ran-Participant-Id': participant.id, 'X-Ran-Participant-Kind': participant.kind }
		: {};
}
