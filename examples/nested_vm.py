from sericite import SericiteEngine


def main() -> None:
    engine = SericiteEngine()
    vm = engine.create_root("""
write_file('/before.txt', 'already here')
child = VM('''
print(path_exists('/before.txt'))
print('42')
''')
print(child.run(), end='')
print(read_file('/before.txt'))
""")
    print(vm.run(), end="")
    vm.dispose()


if __name__ == "__main__":
    main()
