import time


def check(name, call):
    try:
        call()
        result = 'ok'
    except Exception as error:
        result = f'{type(error).__name__}: {error}'.replace('\n', '~')
    print(f'{name}\t{result}', flush=True)


def expect(actual, expected):
    if actual != expected:
        raise AssertionError(f'{actual!r} instead of {expected!r}')


def until(call, seconds=20):
    end = time.monotonic() + seconds
    while True:
        try:
            return call()
        except Exception:
            if time.monotonic() > end:
                raise
            time.sleep(0.1)
