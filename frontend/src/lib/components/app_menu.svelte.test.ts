import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { uiPreferences } from '#lib/stores/uiPreferences.svelte.js';
import * as io from '#lib/io.js';
import { getRanAPI } from '#lib/ran_api.js';
import AppMenu from './app_menu.svelte';

describe('AppMenu settings', () => {
	beforeEach(() => {
		uiPreferences.setAutoOpenReadFiles(true);
	});

	it('toggles whether read files open automatically', async () => {
		render(AppMenu, {
			context: new Map([
				[
					'$_campaignState',
					{
						reset: vi.fn(),
						GetFlow: vi.fn()
					}
				]
			])
		});

		await fireEvent.click(screen.getByRole('button', { name: 'Ran' }));
		const setting = await screen.findByRole('menuitemcheckbox', {
			name: 'Show read files'
		});

		expect(setting).toHaveAttribute('aria-checked', 'true');
		expect(setting.lastElementChild).toHaveTextContent('✓');
		await fireEvent.click(setting);
		expect(uiPreferences.autoOpenReadFiles).toBe(false);
	});
});

it.each(['detection', 'redacted-commands'] as const)(
	'downloads MITRE Attack Flow with the %s profile',
	async (profile) => {
		const request = vi
			.spyOn(getRanAPI(), 'ExportAttackFlow')
			.mockResolvedValue('{"type":"bundle"}');
		const save = vi.spyOn(io, 'saveFile').mockResolvedValue(undefined);
		try {
			render(AppMenu, { context: new Map([['$_campaignState', {}]]) });
			await fireEvent.click(screen.getByRole('button', { name: 'Ran' }));
			const trigger = await screen.findByRole('menuitem', { name: 'Save' });
			const menu = screen.getByRole('menu');
			await fireEvent.keyDown(menu, { key: 'End' });
			await waitFor(() => expect(trigger).toHaveAttribute('data-highlighted'));
			await fireEvent.keyDown(menu, { key: 'ArrowRight' });
			const item = await screen.findByRole('menuitem', { name: /MITRE Attack Flow/ });
			expect(screen.getByRole('menuitem', { name: /Execution history/ })).toHaveTextContent(
				'May contain secrets'
			);
			expect(screen.getByRole('menuitem', { name: /Plan Reuse/ })).toBeInTheDocument();
			await fireEvent.keyDown(item.closest('[role="menu"]')!, { key: 'End' });
			await waitFor(() => expect(item).toHaveAttribute('data-highlighted'));
			await fireEvent.click(item);
			const privacy = await screen.findByRole('checkbox', { name: /Omit commands/ });
			expect(privacy).not.toBeChecked();
			if (profile === 'redacted-commands') await fireEvent.click(privacy);
			await fireEvent.click(screen.getByRole('button', { name: 'Save JSON' }));
			await waitFor(() =>
				expect(save).toHaveBeenCalledWith(
					'{"type":"bundle"}',
					expect.stringMatching(/^campaign_\d{4}-\d{2}-\d{2}T[\d-]+Z\.af\.json$/),
					'application/json'
				)
			);
			expect(request).toHaveBeenCalledWith(profile);
		} finally {
			request.mockRestore();
			save.mockRestore();
		}
	}
);
