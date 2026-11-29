import type { BootstrapOperation } from '#lib/api/index.js';
import type { Participant } from '#lib/participant.js';

const RESULT_DETAIL_ACTIONS = new Set(['start-ranplant-session']);

/**
 * Select concise, semantic action results that belong directly in the
 * operational timeline. Most action results are arbitrary command output and
 * stay in the action drawer; structured lifecycle actions opt in here because
 * their result describes an operational state transition.
 */
export function timelineResultDetail(
	actionId: string,
	success: boolean,
	results: string[] | undefined
): string | undefined {
	if (!success || !RESULT_DETAIL_ACTIONS.has(actionId)) return undefined;
	const result = results?.findLast((candidate) => candidate.trim().length > 0)?.trim();
	if (!result) return undefined;

	const ranplantHandoff = result.match(
		/^Ranplant session (\S+) established for \S+; superseded and closed source session (\S+)$/
	);
	if (ranplantHandoff) {
		return `Closed source session ${ranplantHandoff[2]}; Ranplant session ${ranplantHandoff[1]} is active`;
	}

	return result;
}

export type TtpActionEntry = {
	kind: 'ttp-action';
	id: string;
	ttpId: string;
	ttpName: string;
	ttpTitle?: string;
	args?: Record<string, string>;
	targetId: string;
	targetName: string;
	execSystemId?: string;
	execSystemName?: string;
	status: 'pending' | 'success' | 'partial' | 'failed';
	failReason?: string;
	timestamp?: Date;
	startup?: boolean;
	detail?: string;
	participant?: Participant;
	cleanup?: boolean;
};

/**
 * What an action did to an entity, as decided by the backend.
 *
 * Orthogonal to `EntityEntry.kind`, which says what sort of thing the entity is.
 * Only `observed` is a discovery: `created` entities are the action's own
 * product, and `updated` ones were already on screen before it ran.
 */
export type FactOutcome = 'observed' | 'created' | 'updated';

export type EntityEntry = {
	kind: 'discovery' | 'credential' | 'access-gained';
	/** Defaults to `observed` so pre-outcome records keep their old meaning. */
	outcome?: FactOutcome;
	id: string;
	entityId: string;
	entityName: string;
	entityKind: string;
	cmdId?: string;
	timestamp?: Date;
};

export type RelationEntry = {
	kind: 'relation';
	id: string;
	relationName: string;
	sourceId: string;
	sourceName: string;
	targetId: string;
	targetName: string;
	isExecChannel: boolean;
	cmdId?: string;
	timestamp?: Date;
};

export type EffectEntry = EntityEntry | RelationEntry;
export type BackfillEffect =
	| Omit<EntityEntry, 'cmdId' | 'timestamp'>
	| Omit<RelationEntry, 'cmdId' | 'timestamp'>;

/**
 * A C2 session dying or coming back.
 *
 * Its own entry kind rather than an `EntityEntry`, because it is news about the
 * session, not about the entity: the host is unchanged, so a reconnect filed as
 * an entity fact would be swallowed by the entity-id dedup and never be shown.
 */
export type SessionEventEntry = {
	kind: 'session-lost' | 'session-restored';
	id: string;
	backendId: string;
	entityId: string;
	entityName: string;
	timestamp?: Date;
};

export type ActionGroup = {
	kind: 'action-group';
	action: TtpActionEntry;
	effects: EffectEntry[];
	collapsed: boolean;
	score?: number;
};

export type ParticipantJoinedEntry = {
	kind: 'participant-joined';
	id: string;
	participant: Participant;
	actionId: string;
	timestamp?: Date;
};

export type TopEntry = ActionGroup | EntityEntry | SessionEventEntry | ParticipantJoinedEntry;

/** A historical execution distilled to what the timeline needs to replay it. */
export type BackfillRecord = {
	id: string;
	ttpId: string;
	ttpName: string;
	ttpTitle?: string;
	args?: Record<string, string>;
	targetId: string;
	targetName: string;
	execSystemId?: string;
	execSystemName?: string;
	success: boolean;
	partial?: boolean;
	failReason?: string;
	detail?: string;
	timestampMs: number;
	startedAtMs?: number;
	participant?: Participant;
	cleanup?: boolean;
	effects?: BackfillEffect[];
};

/** An in-flight (dispatched, not yet completed) action to seed as pending. */
export type PendingRecord = Omit<BackfillRecord, 'success' | 'failReason'>;

export class TimelineStore {
	private entries = $state<TopEntry[]>([]);
	private participants = $derived.by(() => {
		const first = new Map<string, ParticipantJoinedEntry>();
		for (const entry of [...this.entries].reverse()) {
			if (entry.kind !== 'action-group') continue;
			const action = entry.action;
			if (!action.participant || action.startup || action.cleanup) continue;
			const previous = first.get(action.participant.id);
			if (
				!previous ||
				(action.timestamp?.getTime() ?? Infinity) < (previous.timestamp?.getTime() ?? Infinity)
			) {
				first.set(action.participant.id, {
					kind: 'participant-joined',
					id: `participant/${action.participant.id}`,
					participant: action.participant,
					actionId: action.id,
					timestamp: action.timestamp
				});
			}
		}
		return [...first.values()];
	});
	hasMultipleParticipants = $derived(this.participants.length >= 2);
	topEntries = $derived.by(() => {
		if (!this.hasMultipleParticipants) return this.entries;
		const joined = new Map(this.participants.map((entry) => [entry.participant.id, entry]));
		const result: TopEntry[] = [];
		for (const entry of this.entries) {
			result.push(entry);
			if (entry.kind !== 'action-group') continue;
			const participant = entry.action.participant;
			const join = participant && joined.get(participant.id);
			if (
				join &&
				!entry.action.cleanup &&
				!entry.action.startup &&
				entry.action.id === join.actionId
			) {
				result.push(join);
				joined.delete(participant!.id);
			}
		}
		return result;
	});
	open = $state(true);

	private index = new Map<string, ActionGroup>();
	private seenEntityIds = new Set<string>();
	private seenRelationIds = new Set<string>();
	private sessionEventSeq = 0;

	pendingCount = $derived(
		this.entries.filter(
			(e): e is ActionGroup => e.kind === 'action-group' && e.action.status === 'pending'
		).length
	);

	/** Prepend a fresh action group and return the reactive proxy stored in the index. */
	private createGroup(entry: Omit<TtpActionEntry, 'kind'>): ActionGroup {
		const action: TtpActionEntry = { kind: 'ttp-action', ...entry };
		const group: ActionGroup = { kind: 'action-group', action, effects: [], collapsed: true };
		this.entries = [group, ...this.entries];
		const proxy = this.entries[0] as ActionGroup;
		this.index.set(entry.id, proxy);
		return proxy;
	}

	private enrichAttribution(action: TtpActionEntry, entry: Omit<TtpActionEntry, 'kind'>): void {
		if (entry.participant) action.participant = entry.participant;
		if (entry.cleanup !== undefined) action.cleanup = entry.cleanup;
		if (entry.timestamp && (!action.timestamp || entry.timestamp < action.timestamp))
			action.timestamp = entry.timestamp;
	}

	addTtpAction(entry: Omit<TtpActionEntry, 'kind'>): void {
		// The ttp-executed SSE may have already created (and resolved) this entry
		// if it beat the HTTP response. Enrich it with the names the UI knows
		// rather than creating a duplicate, and leave the resolved status intact.
		const existing = this.index.get(entry.id);
		if (existing) {
			this.enrichAttribution(existing.action, entry);
			existing.action.ttpId = entry.ttpId;
			existing.action.ttpName = entry.ttpName;
			if (entry.ttpTitle) existing.action.ttpTitle = entry.ttpTitle;
			if (entry.args) existing.action.args = entry.args;
			existing.action.targetId = entry.targetId;
			existing.action.targetName = entry.targetName;
			if (entry.execSystemId) {
				existing.action.execSystemId = entry.execSystemId;
				existing.action.execSystemName = entry.execSystemName;
			}
			return;
		}
		this.createGroup(entry);
	}

	addEntityEvent(entry: EntityEntry): void {
		// Global dedup: each entity id appears at most once across all groups and standalone rows.
		// This matches the previous flat-list dedup behaviour. Reset on clear().
		if (this.seenEntityIds.has(entry.id)) return;

		const outcome = entry.outcome ?? 'observed';
		const group = entry.cmdId ? this.index.get(entry.cmdId) : undefined;

		// An update to something already on screen is not news *about the
		// entity* - but the category can carry news of its own. Catching a shell
		// on a host the campaign already knew updates nothing and still matters,
		// so suppression is scoped to plain discoveries; without that clause the
		// most significant event in a campaign renders as nothing at all.
		const isNewsInItself = entry.kind === 'access-gained' || entry.kind === 'credential';
		if (outcome === 'updated' && !group && !isNewsInItself) return;

		this.seenEntityIds.add(entry.id);

		if (group) {
			group.effects.push(entry);
			return;
		}

		// No group to fold into: still worth a row (a created listener whose
		// action never registered, or a host that called back on its own), and
		// `entityPrefix` labels it by outcome rather than calling it a discovery.
		this.entries = [entry, ...this.entries];
	}

	addRelationEvent(entry: RelationEntry): void {
		if (this.seenRelationIds.has(entry.id)) return;
		this.seenRelationIds.add(entry.id);

		const group = entry.cmdId ? this.index.get(entry.cmdId) : undefined;
		if (group) {
			group.effects.push(entry);
		}
	}

	/**
	 * Record a session breaking or being re-established.
	 *
	 * Deliberately never deduplicated: a session that breaks, comes back and
	 * breaks again is four events, and collapsing them would hide exactly the
	 * churn an operator needs to see. The id is minted here so repeated events
	 * for one backend keep distinct keys.
	 */
	addSessionEvent(entry: Omit<SessionEventEntry, 'kind' | 'id'> & { lost: boolean }): void {
		const { lost, ...rest } = entry;
		this.entries = [
			{
				kind: lost ? 'session-lost' : 'session-restored',
				id: `session-event/${rest.backendId}/${++this.sessionEventSeq}`,
				...rest
			},
			...this.entries
		];
	}

	/**
	 * Record a completed TTP execution (driven by the `ttp-executed` SSE).
	 *
	 * Resolves the matching pending entry when the action was initiated from
	 * this UI. When no entry exists - e.g. the action was fired via the MCP
	 * server or an autonomous plan - it creates a new, already-resolved entry
	 * so MCP-driven actions show up in the timeline, not just the flow page.
	 */
	recordExecutedTtp(entry: Omit<TtpActionEntry, 'kind'>): void {
		const existing = this.index.get(entry.id);
		if (existing) {
			this.enrichAttribution(existing.action, entry);
			if (entry.args) existing.action.args = entry.args;
			if (entry.detail) existing.action.detail = entry.detail;
			if (existing.action.status === 'pending') {
				existing.action.status = entry.status;
				if (entry.status === 'failed') existing.action.failReason = entry.failReason;
			}
			return;
		}
		this.createGroup(entry);
	}

	/**
	 * Seed the timeline with the campaign's existing execution history.
	 *
	 * The store is otherwise live-only: it just listens to SSE events that
	 * arrive after the UI connects, so a session attached to an already-running
	 * campaign would start blank. This replays the persisted records - newest
	 * last so the prepend in `recordExecutedTtp` leaves them newest-first - and
	 * is idempotent via the per-id index, so it's safe to call alongside any
	 * live `ttp-executed` events that race in.
	 */
	backfill(records: BackfillRecord[]): void {
		const ordered = [...records].sort(
			(a, b) => (a.startedAtMs ?? a.timestampMs) - (b.startedAtMs ?? b.timestampMs)
		);
		for (const r of ordered) {
			this.recordExecutedTtp({
				id: r.id,
				ttpId: r.ttpId,
				ttpName: r.ttpName,
				ttpTitle: r.ttpTitle,
				args: r.args,
				targetId: r.targetId,
				targetName: r.targetName,
				execSystemId: r.execSystemId,
				execSystemName: r.execSystemName,
				status: r.partial ? 'partial' : r.success ? 'success' : 'failed',
				failReason: r.success ? undefined : r.failReason,
				detail: r.detail,
				timestamp: new Date(r.startedAtMs ?? r.timestampMs),
				participant: r.participant,
				cleanup: r.cleanup
			});
			for (const effect of r.effects ?? []) {
				if (effect.kind === 'relation') {
					this.addRelationEvent({
						...effect,
						cmdId: r.id,
						timestamp: new Date(r.timestampMs)
					});
				} else {
					this.addEntityEvent({
						...effect,
						cmdId: r.id,
						timestamp: new Date(r.timestampMs)
					});
				}
			}
		}
	}

	/**
	 * Seed in-flight actions as pending entries (driven by `/api/flow`'s
	 * `Ongoing` steps on load). Routed through `addTtpAction` so it's idempotent
	 * against a live `ttp-dispatched` for the same id, and so the eventual
	 * `ttp-executed` resolves the entry in place. Oldest-first so the prepend
	 * leaves the most recently dispatched on top.
	 */
	backfillPending(records: PendingRecord[]): void {
		const ordered = [...records].sort(
			(a, b) => (a.startedAtMs ?? a.timestampMs) - (b.startedAtMs ?? b.timestampMs)
		);
		for (const r of ordered) {
			this.addTtpAction({
				id: r.id,
				ttpId: r.ttpId,
				ttpName: r.ttpName,
				ttpTitle: r.ttpTitle,
				args: r.args,
				targetId: r.targetId,
				targetName: r.targetName,
				execSystemId: r.execSystemId,
				execSystemName: r.execSystemName,
				status: 'pending',
				timestamp: new Date(r.startedAtMs ?? r.timestampMs),
				participant: r.participant,
				cleanup: r.cleanup
			});
		}
	}

	/**
	 * Add durable kubeconfig loads that happened before the frontend connected.
	 * Startup groups live at the oldest end of the newest-first store and use
	 * stable backend IDs, so repeated campaign-state refreshes are idempotent.
	 */
	backfillBootstrap(operations: BootstrapOperation[]): void {
		const timestamp = new Date();
		for (const operation of [...operations].sort((a, b) => b.id.localeCompare(a.id))) {
			if (this.index.has(operation.id)) continue;

			const group: ActionGroup = {
				kind: 'action-group',
				action: {
					kind: 'ttp-action',
					id: operation.id,
					ttpId: '',
					ttpName: operation.name,
					targetId: '',
					targetName: '',
					status: 'success',
					startup: true,
					detail: operation.detail,
					timestamp
				},
				effects: [],
				collapsed: true
			};
			this.entries = [...this.entries, group];
			const proxy = this.entries[this.entries.length - 1] as ActionGroup;
			this.index.set(operation.id, proxy);

			for (const effect of operation.effects) {
				if (this.seenEntityIds.has(effect.entityId)) continue;
				this.seenEntityIds.add(effect.entityId);
				proxy.effects.push({
					kind: effect.category === 'credential' ? 'credential' : 'discovery',
					id: effect.entityId,
					entityId: effect.entityId,
					entityName: effect.entityName,
					entityKind: effect.entityKind
				});
			}
		}
	}

	toggleGroup(cmdId: string): void {
		for (const entry of this.entries) {
			if (entry.kind === 'action-group' && entry.action.id === cmdId) {
				entry.collapsed = !entry.collapsed;
				return;
			}
		}
	}

	clear(): void {
		this.entries = [];
		this.index.clear();
		this.seenEntityIds.clear();
		this.seenRelationIds.clear();
		this.sessionEventSeq = 0;
	}
}

export const timeline = new TimelineStore();
