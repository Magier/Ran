/** A server-managed attribution profile. This is not authentication. */
export type Participant = { id: string; kind: 'human' | 'agent'; name?: string };

const STORAGE_KEY = 'ran.participant.id';
let browserParticipant: Participant | undefined;
let initialization: Promise<Participant[]> | undefined;
let selectionVersion = 0;
let loadCounter = 0;
let lastSuccessfulLoad = 0;
// Profile viewer keys this tab presented. A switched-away identity stays "own"
// only while the server may still count it as connected (its reconnect grace,
// ten seconds by default, plus margin); afterwards another client presenting
// the same profile must become visible again.
const OWN_VIEWER_GRACE_MS = 15_000;
const ownProfileViewerIds = new Map<string, number>();
let ownTokenViewerId: string | undefined;
const selectionListeners = new Set<(participant: Participant | undefined) => void>();

export function getBrowserParticipant(): Participant | undefined {
	return browserParticipant ? { ...browserParticipant } : undefined;
}

export function selectBrowserParticipant(participant: Participant | undefined): void {
	selectionVersion += 1;
	browserParticipant = participant ? { ...participant } : undefined;
	if (participant) {
		const key = `p:${participant.id}`;
		demoteOwnProfileViewerIds(key);
		ownProfileViewerIds.set(key, Number.POSITIVE_INFINITY);
	} else {
		demoteOwnProfileViewerIds();
	}
	if (typeof window !== 'undefined') {
		try {
			if (participant) window.localStorage.setItem(STORAGE_KEY, participant.id);
			else window.localStorage.removeItem(STORAGE_KEY);
		} catch {
			// Restricted storage still allows a page-local selection.
		}
	}
	for (const listener of selectionListeners) listener(participant);
}

/** Notified on every selection change, including automatic restoration of a
 * saved profile, so dependent state (like the SSE viewer identity) can follow. */
export function onParticipantSelectionChange(
	listener: (participant: Participant | undefined) => void
): () => void {
	selectionListeners.add(listener);
	return () => selectionListeners.delete(listener);
}

/** Bootstrap without attribution so an obsolete stored ID cannot block recovery. */
export function initializeParticipants(): Promise<Participant[]> {
	initialization ??= loadParticipants().catch((error) => {
		initialization = undefined;
		throw error;
	});
	return initialization;
}

export async function loadParticipants(): Promise<Participant[]> {
	const load = ++loadCounter;
	const version = selectionVersion;
	const response = await fetch('/api/participants');
	if (!response.ok) throw new Error('Could not load participant profiles');
	const profiles: Participant[] = await response.json();
	// An older response must not overwrite a newer successful restoration, nor a
	// selection made after it began. A newer request that failed invalidates
	// nothing: this response may still restore the saved selection.
	if (load < lastSuccessfulLoad || version !== selectionVersion) return profiles;
	lastSuccessfulLoad = load;
	let id = browserParticipant?.id;
	if (typeof window !== 'undefined') {
		try {
			id = window.localStorage.getItem(STORAGE_KEY) ?? id;
		} catch {
			// Keep the page-local selection when storage is unavailable.
		}
	}
	selectBrowserParticipant(profiles.find((profile) => profile.id === id));
	return profiles;
}

export async function createParticipant(
	name: string,
	kind: Participant['kind']
): Promise<Participant> {
	const response = await fetch('/api/participants', {
		method: 'POST',
		headers: { 'Content-Type': 'application/json' },
		body: JSON.stringify({ name, kind })
	});
	if (!response.ok) throw new Error('Could not create participant profile');
	return response.json();
}

function demoteOwnProfileViewerIds(keep?: string): void {
	const now = Date.now();
	for (const [id, expiry] of ownProfileViewerIds) {
		if (id !== keep && expiry === Number.POSITIVE_INFINITY) {
			ownProfileViewerIds.set(id, now + OWN_VIEWER_GRACE_MS);
		}
	}
}

function pruneExpiredOwnProfileViewerIds(): void {
	const now = Date.now();
	for (const [id, expiry] of ownProfileViewerIds) {
		if (expiry <= now) ownProfileViewerIds.delete(id);
	}
}

/** Whether a viewer entry belongs to this tab: its token, its current profile,
 * or a recently switched-away identity still inside the server's grace. */
export function isOwnViewerId(viewerId: string): boolean {
	if (typeof window !== 'undefined') ownTokenViewerId = `a:${getViewerToken()}`;
	if (viewerId === ownTokenViewerId) return true;
	pruneExpiredOwnProfileViewerIds();
	return ownProfileViewerIds.has(viewerId);
}

export function participantHeaders(): Record<string, string> {
	const participant = getBrowserParticipant();
	return participant ? { 'X-Ran-Participant-Id': participant.id } : {};
}

const VIEWER_STORAGE_KEY = 'ran.viewer.token';
let viewerToken: string | undefined;

export function getViewerToken(): string {
	if (viewerToken) return viewerToken;
	try {
		viewerToken = window.sessionStorage.getItem(VIEWER_STORAGE_KEY) || undefined;
	} catch {
		// Use a page-local token when session storage is unavailable.
	}
	if (!viewerToken) {
		const bytes = crypto.getRandomValues(new Uint8Array(16));
		bytes[6] = (bytes[6] & 15) | 64;
		bytes[8] = (bytes[8] & 63) | 128;
		const hex = Array.from(bytes, (byte) => byte.toString(16).padStart(2, '0')).join('');
		viewerToken = `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`;
		try {
			window.sessionStorage.setItem(VIEWER_STORAGE_KEY, viewerToken);
		} catch {
			// The fallback token lasts for this page only.
		}
	}
	return viewerToken;
}
