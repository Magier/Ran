import type { AttackFlow } from '#lib/api/index.js';

function campaignFilename(now: Date) {
	const timestamp = now.toISOString().replace(/[:.]/g, '-');
	return `campaign_${timestamp}`;
}

export function attackFlowFilename(now = new Date()) {
	return `${campaignFilename(now)}.af.json`;
}

export function buildCampaignFlowDownload(flow: AttackFlow, now = new Date()) {
	return {
		data: JSON.stringify(flow, null, 2),
		filename: `${campaignFilename(now)}.json`,
		mimeType: 'application/json'
	};
}
