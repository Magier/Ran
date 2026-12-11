import { fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { timeline } from '#lib/stores/timelineStore.svelte.js';
import ViewerStatus from './ViewerStatus.svelte';

afterEach(() => {
	vi.useRealTimers();
	timeline.replaceViewers([]);
	timeline.clear();
});

describe('ViewerStatus', () => {
	it('stays hidden when nobody else is watching', () => {
		render(ViewerStatus);
		expect(screen.queryByRole('button', { name: /watching/ })).not.toBeInTheDocument();
	});

	it('shows the watcher count and lists watchers on click', async () => {
		timeline.replaceViewers([
			{ viewerId: 'one', label: 'Alex' },
			{ viewerId: 'two', label: 'Anonymous 1' }
		]);
		render(ViewerStatus);
		const button = screen.getByRole('button', { name: '2 watching' });
		expect(button).toHaveAttribute('title', 'Alex\nAnonymous 1');
		expect(screen.queryByText('Alex')).not.toBeInTheDocument();

		await fireEvent.click(button);
		expect(screen.getByRole('heading', { name: 'Watching' })).toBeInTheDocument();
		expect(screen.getByText('Alex')).toBeInTheDocument();
		expect(screen.getByText('Anonymous 1')).toBeInTheDocument();
		expect(button).toHaveAttribute('aria-expanded', 'true');

		await fireEvent.click(button);
		expect(screen.queryByRole('heading', { name: 'Watching' })).not.toBeInTheDocument();
	});

	it('closes the watcher list when the button loses focus', async () => {
		timeline.replaceViewers([{ viewerId: 'one', label: 'Alex' }]);
		render(ViewerStatus);
		const button = screen.getByRole('button', { name: '1 watching' });
		await fireEvent.click(button);
		expect(screen.getByText('Alex')).toBeInTheDocument();
		await fireEvent.blur(button);
		expect(screen.queryByText('Alex')).not.toBeInTheDocument();
	});

	it('reveals a roster entry once its own-identity grace expires', async () => {
		vi.useFakeTimers();
		const { selectBrowserParticipant } = await import('#lib/participant.js');
		const human = { id: 'alice', name: 'Alice', kind: 'human' as const };
		const bob = { id: 'bob', name: 'Bob', kind: 'human' as const };
		selectBrowserParticipant(human);
		// Roster: own current identity, a previous identity still in grace that
		// another browser keeps presenting, and one unrelated viewer.
		selectBrowserParticipant(bob);
		timeline.replaceViewers([
			{ viewerId: 'p:alice', label: 'Alice' },
			{ viewerId: 'p:bob', label: 'Bob' },
			{ viewerId: 'p:other', label: 'Other' }
		]);
		render(ViewerStatus);
		expect(screen.getByRole('button', { name: '1 watching' })).toBeInTheDocument();

		await vi.advanceTimersByTimeAsync(16_000);
		expect(screen.getByRole('button', { name: '2 watching' })).toBeInTheDocument();
		selectBrowserParticipant(undefined);
	});
});
