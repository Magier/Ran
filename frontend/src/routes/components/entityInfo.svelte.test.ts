import { render, screen } from '@testing-library/svelte';
import { expect, it, vi } from 'vitest';
import EntityInfo from './entityInfo.svelte';

const { getObjectById } = vi.hoisted(() => ({ getObjectById: vi.fn() }));
vi.mock('#lib/components/CampaignState.svelte.js', () => ({
	getCampaignState: () => ({
		getObjectById,
		graph: { nodes: [] },
		api: { GetApplicableTTPs: async () => [] }
	})
}));

it.each([undefined, 'Checkout'])('shows the resource name once with alias %s', (displayName) => {
	const id = 'pod-1';
	const name = 'checkout-79fb';
	getObjectById.mockReturnValue({ id, name, displayName, kind: 'Pod' });
	render(EntityInfo, { objectId: id, class: undefined });
	expect(screen.getByText(name)).toBeVisible();
	if (displayName) {
		expect(screen.getByText(displayName)).toBeVisible();
		expect(screen.getByText('Resource name:').parentElement).toHaveTextContent(name);
	} else {
		expect(screen.queryByText('Resource name:')).toBeNull();
	}
});
