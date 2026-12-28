import { fireEvent, render, screen } from '@testing-library/svelte';
import { expect, it, vi } from 'vitest';
import RenameEntity from './rename_entity.svelte';

it('discards the draft without saving on Escape or Cancel', async () => {
	const onsave = vi.fn();
	render(RenameEntity, { name: 'Pod', onsave });
	for (const mode of ['escape', 'cancel']) {
		await fireEvent.keyDown(window, { key: 'F2' });
		const input = screen.getByRole('textbox');
		expect(input).toHaveValue('Pod');
		await fireEvent.input(input, { target: { value: 'Draft' } });
		if (mode === 'escape') await fireEvent.keyDown(input, { key: 'Escape' });
		else await fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
		expect(screen.queryByRole('textbox')).toBeNull();
	}
	expect(onsave).not.toHaveBeenCalled();
});

it('keeps the failed draft editable and closes after a successful retry', async () => {
	const onsave = vi
		.fn()
		.mockRejectedValueOnce(new Error('Name too long'))
		.mockResolvedValueOnce(undefined);
	render(RenameEntity, { name: 'Pod', onsave });
	await fireEvent.keyDown(window, { key: 'F2' });
	await fireEvent.input(screen.getByRole('textbox'), { target: { value: 'Lab' } });
	await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
	expect(await screen.findByRole('alert')).toHaveTextContent('Name too long');
	expect(screen.getByRole('textbox')).toHaveValue('Lab');
	await fireEvent.click(screen.getByRole('button', { name: 'Save' }));
	expect(screen.queryByRole('textbox')).toBeNull();
	expect(onsave.mock.calls).toEqual([['Lab'], ['Lab']]);
});
