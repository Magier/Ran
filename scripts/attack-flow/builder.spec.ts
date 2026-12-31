// Run inside MITRE Attack Flow Builder's Vitest environment. See README.md.
import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { expect, it } from 'vitest';
import { DiagramModelFile, DiagramObjectFactory } from '@OpenChart/DiagramModel';
import {
    AttackFlow, AttackFlowObjects, BaseObjects, StixObjects, StixObservables
} from '@/assets/configuration/AttackFlowTemplates';
import Validator from '@/assets/configuration/AttackFlowValidator/AttackFlowValidator';
import { StixToAttackFlowConverter } from '@/assets/scripts/StixToAttackFlow/StixToAttackFlow';

const directory = process.env.RAN_ATTACK_FLOW_DIR!;
const profiles = readdirSync(directory).filter(name => name.endsWith('.af.json')).map(name => name.slice(0, -8));
it.each(profiles)('imports %s in Builder', profile => {
    const file = join(directory, profile + '.af.json');
    const bundle = JSON.parse(readFileSync(file, 'utf8'));
    const factory = new DiagramObjectFactory({
        id: 'attack_flow_v2',
        canvas: AttackFlow,
        templates: [...AttackFlowObjects, ...BaseObjects, ...StixObjects, ...StixObservables]
    });
    const diagram = new StixToAttackFlowConverter(factory).convert(bundle);
    const validator = new Validator();
    validator.run(new DiagramModelFile(factory, diagram));
    expect(validator.getErrors()).toEqual([]);
    if (profile === 'detection') {
        const action = diagram.objects.find(o => o.id === 'action');
        const ttp = new Map(action.properties).get('ttp');
        expect(new Map(ttp).get('technique')).toBe('T1059.004');
    }
    if (profile !== 'timeline' && profile !== 'aliases') return;

    // Check connected latches in the imported model, not just JSON references.
    const blocks = diagram.objects.filter(o => ['action', 'asset', 'infrastructure'].includes(o.id));
    const byId = new Map(diagram.objects.map(o => [o.instance, o]));
    const owners = new Map();
    for (const block of blocks) {
        for (const id of Object.values(block.anchors)) {
            for (const latch of byId.get(id).latches) owners.set(latch, block);
        }
    }
    if (profile === 'aliases') {
        const name = block => new Map(block.properties).get('name');
        const action = blocks.find(o => name(o) === 'Check Token Permissions');
        const lines = diagram.objects.filter(o => o.id === 'dynamic_line');
        const linkedAssets = lines.filter(l => owners.get(l.source) === action &&
            owners.get(l.target)?.id === 'asset').map(l => name(owners.get(l.target)));
        expect(linkedAssets).toEqual(['reader']);
        const inbound = type => lines.filter(l => new Map(l.properties).get('relationship_type') === type);
        const context = inbound('execution-context-for');
        expect(context).toHaveLength(1);
        expect(owners.get(context[0].target)).toBe(action);
        const pod = owners.get(context[0].source);
        expect(name(pod)).toBe('agent-worker-7xcpq');
        const description = block => new Map(block.properties).get('description');
        expect(description(pod)).toBe('Kind: Pod\nNamespace: first');
        expect(blocks.filter(o => name(o) === name(pod)).map(description).sort())
            .toEqual(['Kind: Pod\nNamespace: first', 'Kind: Pod\nNamespace: second']);
        const dispatch = inbound('dispatches-to');
        expect(dispatch).toHaveLength(1);
        expect(owners.get(dispatch[0].target)).toBe(pod);
        // The backend was also a target. Both edges must use the same block.
        const controller = owners.get(dispatch[0].source);
        expect(controller.id).toBe('asset');
        expect(name(controller)).toBe('controller');
        expect(blocks.filter(o => name(o) === 'controller')).toHaveLength(1);
        expect(lines.some(line => owners.get(line.target) === controller &&
            owners.get(line.source)?.id === 'action')).toBe(true);
        return;
    }
    const assets = blocks.filter(o => o.id === 'asset');
    expect(assets).toHaveLength(6);
    for (const asset of assets) {
        expect(new Map(asset.properties).get('name')).toMatch(/^private-[0-5]$/);
    }
    const timeline = diagram.objects.filter(o => o.id === 'dynamic_line'
        && new Map(o.properties).get('relationship_type') === 'next-in-timeline');
    expect(timeline).toHaveLength(7);
    const seen = new Set([owners.get(timeline[0].source)]);
    for (const line of timeline) {
        const from = owners.get(line.source);
        const to = owners.get(line.target);
        expect(from.id).toBe('action');
        expect(to.id).toBe('action');
        expect(seen.has(from)).toBe(true);
        seen.add(to);
    }
    expect(seen.size).toBe(8);
});
