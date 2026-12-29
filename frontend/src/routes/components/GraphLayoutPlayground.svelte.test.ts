import { fireEvent, render, screen } from '@testing-library/svelte';
import { expect, it, vi } from 'vitest';
import GraphLayoutPlayground from './GraphLayoutPlayground.svelte';
import { DEFAULT_LAYOUT_PARAMS } from './elk_layout';

it('only runs a global layout when explicitly requested', async () => {
	const onRelayout = vi.fn();
	render(GraphLayoutPlayground, { props: { params: { ...DEFAULT_LAYOUT_PARAMS }, onRelayout } });
	await fireEvent.click(screen.getByRole('button', { name: 'Toggle layout playground' }));
	const slider = screen.getByLabelText('Edge-node spacing');
	await fireEvent.input(slider, { target: { value: '0' } });
	expect(slider).toHaveValue('0');
	await fireEvent.click(screen.getByRole('button', { name: 'reset' }));
	expect(slider).toHaveValue(String(DEFAULT_LAYOUT_PARAMS.edgeNodeSpacing));
	expect(onRelayout).not.toHaveBeenCalled();
	await fireEvent.click(screen.getByRole('button', { name: 'Reorganize graph' }));
	expect(onRelayout).toHaveBeenCalledOnce();
});
