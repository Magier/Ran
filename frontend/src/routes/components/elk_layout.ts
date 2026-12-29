import type cytoscape from 'cytoscape';

/** Rejects positions with non-finite coordinates or extreme values. */
export function isValidPosition(pos: unknown): pos is { x: number; y: number } {
	if (!pos || typeof pos !== 'object') return false;
	const { x, y } = pos as { x: number; y: number };
	return (
		typeof x === 'number' &&
		typeof y === 'number' &&
		isFinite(x) &&
		isFinite(y) &&
		!isNaN(x) &&
		!isNaN(y) &&
		Math.abs(x) < 1e6 &&
		Math.abs(y) < 1e6
	);
}

/**
 * Maps node kind → ELK layer index (lower = further left = earlier in attack chain).
 * Unmapped kinds land wherever ELK's topological sort places them.
 */
export const NODE_LAYER: Record<string, number> = {
	// Top-level environment boundaries
	OperatorHost: 0,
	Cluster: 3,
	Namespace: 3,
	// Attack origin
	C2: 0,
	// External machines / adversary infrastructure
	Adversary: 1,
	System: 1,
	// C2 channels. Listeners and redirectors are absent on purpose: both render as
	// badges on their C2 rather than as nodes, so they never reach the layout.
	Session: 2,
	// Cluster entry points
	Ingress: 3,
	Service: 3,
	AppService: 4,
	// Workloads
	Pod: 4,
	Container: 4,
	MicroService: 4,
	AbstractWorkload: 4,
	Deployment: 4,
	ReplicaSet: 4,
	StatefulSet: 4,
	DaemonSet: 4,
	Job: 4,
	CronJob: 4,
	// RBAC / k8s resources (tend to be used BY workloads, so one step right)
	ServiceAccount: 5,
	K8sCredential: 5,
	Role: 5,
	ClusterRole: 5,
	RoleBinding: 5,
	ClusterRoleBinding: 5,
	User: 5,
	Group: 5,
	ConfigMap: 5,
	ServiceMonitor: 5,
	Secret: 5,
	Volume: 5,
	// Control plane
	KubeApiServer: 6,
	ControlPlane: 6,
	// Infrastructure nodes (also pushed south via priority)
	Node: 7,
	ClusterNode: 7,
	// Cloud resources
	GCPBucket: 8,
	GCPServiceAccount: 8,
	GCPServiceAccountToken: 8,
	MetadataServer: 8,
	GCPMetadataServer: 8
};

export type LayeringStrategy = 'NETWORK_SIMPLEX' | 'LONGEST_PATH' | 'INTERACTIVE' | 'MIN_WIDTH';
export type NodePlacementStrategy =
	| 'BRANDES_KOEPF'
	| 'NETWORK_SIMPLEX'
	| 'LINEAR_SEGMENTS'
	| 'SIMPLE';

export type LayoutParams = {
	// Spacing
	layerSpacing: number; // horizontal gap between attack-chain layers
	nodeSpacing: number; // vertical gap between nodes in the same layer
	edgeNodeSpacing: number; // gap between edges and nodes across layer boundaries
	aspectRatio: number; // target width/height ratio for the overall layout
	// Compound (namespace) sub-layout
	compoundLayerSpacing: number; // horizontal gap inside compounds
	compoundPadding: number; // padding inside namespace compound nodes
	compoundNodeSpacing: number; // vertical gap inside compounds
	viewportPadding: number; // margin in screen pixels

	// Animation
	animationDuration: number; // ms; 0 = instant
	// Strategies
	layeringStrategy: LayeringStrategy;
	nodePlacementStrategy: NodePlacementStrategy;
};

export const DEFAULT_LAYOUT_PARAMS: LayoutParams = {
	layerSpacing: 24,
	nodeSpacing: 18,
	edgeNodeSpacing: 8,
	aspectRatio: 1.6,
	compoundLayerSpacing: 16,
	compoundPadding: 8,
	compoundNodeSpacing: 12,
	viewportPadding: 24,

	animationDuration: 250,
	layeringStrategy: 'NETWORK_SIMPLEX',
	nodePlacementStrategy: 'BRANDES_KOEPF'
};

// Both layout paths grow to the right. Layers advance along x and
// neighbors in the same layer are separated along y.
export function spacingFor(params: LayoutParams, insideCompound: boolean) {
	return insideCompound
		? { x: params.compoundLayerSpacing, y: params.compoundNodeSpacing }
		: { x: params.layerSpacing, y: params.nodeSpacing };
}

function layeredOptions(params: LayoutParams, insideCompound: boolean) {
	const { x, y } = spacingFor(params, insideCompound);
	return {
		'elk.algorithm': 'layered',
		'elk.direction': 'RIGHT',
		'elk.layered.spacing.nodeNodeBetweenLayers': String(x),
		'elk.spacing.nodeNode': String(y)
	} as const;
}

/** Serialise a position for the elk.position layout option. */
function elkPos(x: number, y: number): string {
	return `(${Math.round(x)},${Math.round(y)})`;
}

/**
 * Builds a Cytoscape layout options object that drives ELK.
 *
 * @param positions - Saved positions from sessionStorage; used as hints for
 *                    elk.interactiveLayout.
 * @param params - Tunable spacing parameters (defaults to DEFAULT_LAYOUT_PARAMS).
 * @param fixedPositions - Explicit user positions that ELK must not replace.
 */
export function createElkLayout(
	positions: Record<string, { x: number; y: number }> = {},
	params: LayoutParams = DEFAULT_LAYOUT_PARAMS,
	fixedPositions: Record<string, { x: number; y: number }> = {}
): cytoscape.ElkLayoutOptions {
	const p = params.compoundPadding;
	const compoundPad = `[top=${p},left=${p},bottom=${p},right=${p}]`;

	return {
		name: 'elk',
		nodeDimensionsIncludeLabels: true,
		fit: false,
		animate: params.animationDuration > 0,
		animationDuration: params.animationDuration,
		// ELK position options are hints, not constraints. Cytoscape applies this
		// transform to the final position of each leaf node, making user drags hard
		// constraints while new and untouched nodes remain layout-managed.
		transform: (node, position) => fixedPositions[node.id()] ?? position,

		elk: {
			...layeredOptions(params, false),
			// Process child-to-external edges (for example local kubeconfig → cluster)
			// in the same run so compound parents receive meaningful ordering.
			'org.eclipse.elk.hierarchyHandling': 'INCLUDE_CHILDREN',
			'elk.aspectRatio': String(params.aspectRatio),
			'elk.layered.spacing.edgeNodeBetweenLayers': String(params.edgeNodeSpacing),
			'elk.edgeRouting': 'SPLINES',
			'elk.interactiveLayout': 'true',
			'elk.layered.considerModelOrder.strategy': 'NODES_AND_EDGES',
			'elk.layered.crossingMinimization.strategy': 'LAYER_SWEEP',
			'elk.layered.layering.strategy': params.layeringStrategy,
			'elk.layered.nodePlacement.strategy': params.nodePlacementStrategy,
			'elk.padding': '[top=20,left=20,bottom=20,right=20]'
		},

		nodeLayoutOptions: (node: cytoscape.NodeSingular) => {
			const opts: Record<string, string> = {};

			const pos = positions[node.id()];
			if (pos) {
				opts['elk.position'] = elkPos(pos.x, pos.y);
			}

			// A compound participates in its parent's layered layout as one node, so
			// it needs its own layer hint even though its children use a local layout.
			const kind: string = node.data('kind') ?? '';
			const layer = NODE_LAYER[kind];
			if (layer !== undefined) {
				opts['elk.layered.layering.layer'] = String(layer);
			}
			if (kind === 'OperatorHost') {
				opts['org.eclipse.elk.layered.layering.layerConstraint'] = 'FIRST';
			}

			if (node.isParent()) {
				// A single layered hierarchy is required for edges that cross compound
				// boundaries. Mixing stress sub-layouts with INCLUDE_CHILDREN makes ELK
				// treat child and external endpoints as belonging to different runs.
				Object.assign(opts, layeredOptions(params, true));
				opts['elk.padding'] = compoundPad;
			}

			return opts;
		}
	};
}
