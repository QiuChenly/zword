"""Negative controls for recorded paths. These tests need no debugger or toolchain."""
import copy
import json
from pathlib import Path
import runpy
import tempfile
import unittest

REBUILD = runpy.run_path(str(Path(__file__).resolve().parents[3] / 'scripts/rebuild-runtime-view.py'))


def record(n):
    args = dict.fromkeys(REBUILD['REGS'], '0x0')
    args.update(rdi='0x1000', rsi=hex(n))
    steps = [{'pc':hex(i), 'next':hex(i+1), 'memory':[]} for i in range(4,8)]
    for index, op, data in [(0, 'read', 40), (2,'write',40+n)]:
        steps[index]['memory'].append({'op':op, 'address':'0x1000','size':1,'value':hex(data)})
    lines = [('read','let read1 = load_u8(buffer + 0x0)','0x28'),
             ('branch','assume(arg2 == 0)' if not n else 'assume(arg2 != 0)','0x6'),
             ('write','store_u8(buffer + 0x0, u8((read1 + arg2)))',hex(40+n)),
             ('return','return (read1 + arg2)',hex(40+n))]
    path = {'available':5,'unknown':0,'truncated':False,'statements':[
        {'step':i,'kind':kind,'code':text,'value':val,'derived':True} for i,(kind,text,val) in enumerate(lines)]}
    return {'binaryId':'a'*64,'trace':{'backend':'unit','entry':'0x4','stop':'returned','initial':args,
            'steps':steps,'final':{'rax':hex(40+n)},'buffer':[0,[40]],'path':path}}


class Replay(unittest.TestCase):
    def combine(self, *records):
        with tempfile.TemporaryDirectory() as tmp:
            files=[]
            for i,r in enumerate(records):
                file=Path(tmp)/f'{i}.json'
                file.write_text(json.dumps(r))
                files.append(file)
            return REBUILD['rebuild'](files)

    def test_opposite_guards_only_collapse_with_an_identical_suffix(self):
        a,b=record(0),record(2)
        result=self.combine(a,b)
        self.assertEqual(len(result['folded']),1)
        self.assertEqual(len(result['origins'][-1]['records']),2)
        self.assertIn('field_0_u8 + arg2',result['text'])
        self.assertIn('assume',self.combine(a)['text'])
        b['trace']['path']['statements'][-1]['code']='return 42'
        self.assertIn('} else {',self.combine(a,b)['text'])

    def test_do_not_merge_incompatible_records(self):
        a=record(1)
        for key,bad in [('entry','0x8'),('backend','other')]:
            b=copy.deepcopy(a)
            b['trace'][key]=bad
            with self.assertRaises(ValueError):
                self.combine(a,b)
        with self.assertRaises(ValueError):
            self.combine(a,dict(a,binaryId='b'*64))

    def test_reject_changed_or_incomplete_evidence(self):
        for mutation in ('return','source','guard','memory','unknown','truncated','stop','omitted','unsupported','live'):
            r=record(2)
            t=r['trace']
            lines=t['path']['statements']
            if mutation=='return': lines[-1]['code']='return 43'
            if mutation=='source': t['steps'][1]['pc']='0x1'
            if mutation=='guard': lines[1]['code']='assume(arg2 == 0)'
            if mutation=='memory': t['buffer'][1]=[3]
            if mutation=='unknown': lines[0]['derived']=False
            if mutation=='truncated': t['path']['truncated']=True
            if mutation=='stop': t['stop']='fault'
            if mutation=='omitted': del lines[2]
            if mutation=='unsupported': lines[-1]['code']='return unsupported(42)'
            if mutation=='live': r['lldb']={'before':'00','steps':t['steps']}
            with self.subTest(mutation=mutation), self.assertRaises(ValueError):
                self.combine(r)


if __name__=='__main__':
    unittest.main()
