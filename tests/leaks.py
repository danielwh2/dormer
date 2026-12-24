"""Exercise Scene worker shutdown and IOSurface eviction under Apple's leaks."""
import json
import subprocess


def main():
    operations = [
        ('preview_open', dict(backend='scene', clock='manual', url='about:blank', width=320, height=180)),
        ('preview_evaluate', dict(expression="document.body.innerHTML='<button>Actions</button>'")),
        ('scene_render', dict(format='iosurface')),
        ('preview_close', {}),
    ]
    # Repeated close must free unclaimed frames. Also force eviction in one live tab.
    cycles = 32
    batch = operations*cycles + operations[:2] + [operations[2]]*32 + operations[3:]
    requests = ''.join(json.dumps(dict(name=name, arguments=args))+'\n' for name,args in batch)
    result = subprocess.run(['leaks','--atExit','--','build/dormer','session'], input=requests,
                            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=60, text=True)
    replies = []
    for line in result.stdout.splitlines():
        if line.startswith('{'):
            replies.append(json.loads(line))
        else:
            print(line)
    result.check_returncode()
    assert len(replies) == len(batch)
    assert all('error' not in reply for reply in replies)
    assert len({r['iosurfaceId'] for r in replies if 'iosurfaceId' in r}) == cycles+32
    print(f'Checked {cycles} Scene worker cycles including IOSurface eviction')


if __name__ == '__main__':
    main()
