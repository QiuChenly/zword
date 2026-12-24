#!/usr/bin/env python3
"""Validate and combine Studio path records offline. No debugger or executable input."""
import argparse
import ast
import json
import operator
from pathlib import Path
import re

MASK = (1 << 64) - 1
REGS = ('rdi', 'rsi', 'rdx', 'rcx', 'r8', 'r9')
BINARY = {ast.Add:operator.add, ast.Sub:operator.sub, ast.Mult:operator.mul,
          ast.BitAnd:operator.and_, ast.BitOr:operator.or_, ast.BitXor:operator.xor,
          ast.LShift:operator.lshift, ast.RShift:operator.rshift}
COMPARISON = {ast.Eq:operator.eq, ast.NotEq:operator.ne, ast.Lt:operator.lt,
              ast.LtE:operator.le, ast.Gt:operator.gt, ast.GtE:operator.ge}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def word(text):
    require(isinstance(text, str) and re.fullmatch(r'0x[0-9a-f]{1,16}', text), 'invalid hex word')
    return int(text, 16)


def value(node, names, depth=0):
    """Interpret a small fixed-width arithmetic grammar. Never evaluate source code."""
    require(depth <= 64, 'nesting limit')
    def child(n):
        return value(n, names, depth+1)
    if isinstance(node, ast.Constant) and type(node.value) is int and 0 <= node.value <= MASK:
        return node.value
    if isinstance(node, ast.Name) and node.id in names:
        return names[node.id]
    if isinstance(node, ast.BinOp) and type(node.op) in BINARY:
        a, b = child(node.left), child(node.right)
        if isinstance(node.op, (ast.LShift, ast.RShift)):
            require(0 <= b < 64, 'invalid shift')
        return BINARY[type(node.op)](a, b) & MASK
    if isinstance(node, ast.Call) and isinstance(node.func, ast.Name) and not node.keywords and len(node.args)==1:
        cast = re.fullmatch(r'([ui])(8|16|32|64)', node.func.id)
        if cast:
            modulus = 1 << int(cast[2])
            n = child(node.args[0]) % modulus
            return n - modulus if cast[1]=='i' and n >= modulus//2 else n
    raise ValueError('unsupported expression')


def replay(record):
    trace = record['trace']
    path = trace['path']
    require(trace['stop']=='returned' and not path['unknown'] and not path['truncated'], 'incomplete path, keep raw trace')
    steps = trace['steps']
    require(0 < len(steps) <= 2048 and steps[0]['pc']==trace['entry'], 'invalid trace entry')
    require(0 < len(path['statements']) <= 512, 'statement limit')
    names = {f'arg{i+1}':word(trace['initial'][reg]) for i,reg in enumerate(REGS)}
    mem, base = bytearray(), 0
    if trace.get('buffer') is not None:
        slot, raw = trace['buffer']
        require(type(slot) is int and 0 <= slot < 6 and 1 <= len(raw) <= 256, 'invalid private buffer')
        mem = bytearray(raw).ljust(4096,b'\0')
        base = names['buffer'] = names[f'arg{slot+1}']
    live = record.get('lldb')
    if live:
        size = len(bytes.fromhex(live['before']))
        require(0 < size <= len(mem) and live['before']==mem[:size].hex() and len(live['steps'])==len(steps),'LLDB input mismatch')
    grouped = [[] for _ in steps]
    last = -1
    for s in path['statements']:
        k=s['step']
        require(type(k) is int and last <= k < len(steps) and k>=0 and s['derived'], 'invalid statement origin')
        grouped[k].append(s)
        last=k
    output, result = [], None
    for k, (step, lines) in enumerate(zip(steps, grouped)):
        word(step['pc'])
        if k+1 < len(steps):
            require(step['next']==steps[k+1]['pc'], 'PC discontinuity')
        accesses = [m for m in step['memory'] if base <= word(m['address']) < base+len(mem)]
        for s in lines:
            code, kind = s['code'], s['kind']
            require(len(code) <= 1024 and re.fullmatch(r'[a-z0-9_ ()+*^&|<>=!,\-]+',code), 'invalid statement')
            def expr(text):
                return ast.parse(text,mode='eval').body
            if kind in ('read','write'):
                read = kind=='read'
                m = re.fullmatch(r'let (read[0-9]+) = load_u(8|16|32|64)\(buffer \+ (0x[0-9a-f]+)\)',code) if read else re.fullmatch(
                    r'store_u(8|16|32|64)\(buffer \+ (0x[0-9a-f]+), (.+)\)',code)
                require(m and accesses, 'unmatched memory statement')
                width = int(m[2 if read else 1])//8
                offset = word(m[3 if read else 2])
                event = accesses.pop(0)
                require(offset+width <= len(mem) and event['op']==kind and word(event['address'])==base+offset
                        and event['size']==width and event['value']==s['value'], 'memory origin mismatch')
                if read:
                    require(m[1] not in names, 'redefined read')
                    n = names[m[1]] = int.from_bytes(mem[offset:offset+width],'little')
                else:
                    n = value(expr(m[3]), names)
                    mem[offset:offset+width] = n.to_bytes(width,'little')
                require(n==word(s['value']), 'computed memory value mismatch')
            elif kind=='branch':
                require(code.startswith('assume(') and code.endswith(')'), 'bad guard')
                guard=expr(code[7:-1])
                require(isinstance(guard,ast.Compare) and len(guard.ops)==1 and type(guard.ops[0]) in COMPARISON,
                        'unsupported predicate')
                require(COMPARISON[type(guard.ops[0])](value(guard.left,names),value(guard.comparators[0],names)), 'false path condition')
            elif kind=='return':
                require(result is None and k==len(steps)-1 and code.startswith('return '), 'misplaced return')
                result = value(expr(code[7:]),names)
                require(result==word(s['value'])==word(trace['final']['rax']), 'computed return mismatch')
            else:
                raise ValueError('unsupported path event')
            output.append((code,k,step['pc']))
        require(not accesses,'omitted private memory operation')
        if live:
            observed = live['steps'][k]
            require(observed['pc']==step['pc'] and observed.get('bytes',observed.get('order'))==mem[:size].hex(), 'live PC or memory mismatch')
    require(result is not None,'missing return')
    if live:
        require(result==word(live['result'])==word(live['steps'][-1]['return']) and mem[:size].hex()==live['after'],'live result mismatch')
    # Temporary names refer to memory versions. Two reads at the same offset
    # can observe different values. Keep a separate name for each occurrence.
    aliases, counts, normalized = {}, {}, []
    for code, k, pc in output:
        load = re.fullmatch(r'let (read[0-9]+) = load_u(8|16|32|64)\(buffer \+ (0x[0-9a-f]+)\)', code)
        if load:
            field = f'field_{word(load[3]):x}_u{load[2]}'
            counts[field]=counts.get(field,0)+1
            aliases[load[1]]=field if counts[field]==1 else f'{field}_v{counts[field]}'
        normalized.append((re.sub(r'\bread[0-9]+\b',lambda m:aliases[m[0]],code),k,pc))
    return normalized


def rebuild(paths):
    require(0 < len(paths) <= 128, 'supply 1 to 128 trace files')
    root, identity, covered, live_count, total = {}, None, set(), 0, 0
    for index, file in enumerate(paths):
        require(file.is_file() and file.stat().st_size<=8*1024*1024,'invalid trace file')
        record = json.loads(file.read_bytes())
        trace = record['trace']
        binary = record.get('binary_id',record.get('binaryId'))
        require(isinstance(binary,str) and re.fullmatch('[a-f0-9]{64}',binary),'missing binary identity')
        current = (binary,word(trace['entry']),trace['backend'], trace['path']['available'])
        require(identity is None or identity==current,'cannot merge different images, entries or backends')
        identity=current
        node=root
        for code,k,pc in replay(record):
            child=node.setdefault(code, {'evidence':[], 'children':{}})
            child['evidence'].append([index,k,pc])
            node=child['children']
        total+=len(trace['steps'])
        covered.update(s['pc'] for s in trace['steps'])
        live_count+=bool(record.get('lldb'))
    require(len(covered)<=identity[3], 'invalid coverage')
    lines, origins, folded = [], [], []
    def identical_suffix(left, right):
        # Only collapse complementary observations with a completely identical
        # linear suffix. Keep both recorded predicates in the evidence file.
        shared = result = {}
        while len(left)==len(right)==1:
            key, a = next(iter(left.items()))
            if key not in right:
                return None
            b = right[key]
            result[key] = {'evidence':a['evidence']+b['evidence'], 'children':{}}
            result = result[key]['children']
            left, right = a['children'], b['children']
        return shared if not left and not right and shared else None
    def emit(code, evidence=None):
        lines.append(code)
        if evidence:
            origins.append({'line':len(lines), 'records':evidence})
    def render(node, indent):
        while len(node)==1:
            code, data=next(iter(node.items()))
            emit(indent+code,data['evidence'])
            node=data['children']
        if not node:
            return
        # Only pair complementary conditions on identical operands. Keep
        # distinct observed alternatives even if their outputs happen to agree.
        matches = [re.fullmatch(r'assume\((.+) (==|!=|>=|<=|>|<) (.+)\)',c) for c in node]
        inverse={'==':'!=','!=':'==','>':'<=','<':'>=','<=':'>','>=':'<'}
        if len(matches)==2 and all(matches):
            a,b=matches
            if (a[1],inverse[a[2]],a[3])==(b[1],b[2],b[3]):
                left,right=node.values()
                same = identical_suffix(left['children'],right['children'])
                if same:
                    folded.append({'guards':[a[0],b[0]], 'records':left['evidence']+right['evidence']})
                    render(same,indent)
                    return
                emit(indent+'if ('+a[0][7:-1]+') {',left['evidence'])
                render(left['children'],indent+'    ')
                emit(indent+'} else {',right['evidence'])
                render(right['children'],indent+'    ')
                emit(indent+'}')
                return
        for code,data in node.items():
            emit(indent+'observed {')
            emit(indent+'    '+code,data['evidence'])
            render(data['children'],indent+'    ')
            emit(indent+'}')
    emit('// Observed paths only. Unsigned arithmetic wraps at the stated width.')
    emit('// Unseen paths remain unknown. Field names label offsets. Return denotes the RAX observation.')
    render(root,'')
    return {'binary_id':identity[0], 'entry':hex(identity[1]), 'records':len(paths), 'live_records':live_count,
            'visited':[len(covered),identity[3]], 'steps':total, 'text':'\n'.join(lines)+'\n', 'origins':origins,
            'folded':folded, 'inputs':[p.name for p in paths]}


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('records',type=Path,nargs='+')
    parser.add_argument('--output',type=Path,required=True,help='new directory for the view and line evidence')
    args=parser.parse_args()
    try:
        result=rebuild(args.records)
    except (KeyError, TypeError, ValueError, OverflowError, SyntaxError, RecursionError, OSError) as e:
        parser.error(str(e))
    args.output.mkdir(mode=0o700)
    (args.output/'observed.c').write_text(result['text'])
    (args.output/'evidence.json').write_text(json.dumps(result,ensure_ascii=False,indent=2)+'\n')
    print('Replayed',result['records'],'records,',result['live_records'],'with native observations,',result['steps'],'steps')

if __name__=='__main__':
    main()
