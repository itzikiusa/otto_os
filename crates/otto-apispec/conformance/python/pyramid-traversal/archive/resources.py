"""The tree behind the addresses: every segment is one __getitem__."""


class Root:
    __name__ = ""
    __parent__ = None

    def __init__(self, request):
        self.request = request

    def __getitem__(self, name):
        if name == "boxes":
            return Boxes(name, self)
        if name == "people":
            return People(name, self)
        raise KeyError(name)


class Node:
    def __init__(self, name, parent):
        self.__name__ = name
        self.__parent__ = parent


class Boxes(Node):
    def __getitem__(self, box_id):
        if box_id.isdigit():
            return Box(box_id, self)
        raise KeyError(box_id)


class Box(Node):
    children = {}

    def __getitem__(self, name):
        return self.children[name](name, self)


class Letters(Node):
    def __getitem__(self, letter_id):
        if letter_id.isdigit():
            return Letter(letter_id, self)
        raise KeyError(letter_id)


class Letter(Node):
    pass


class People(Node):
    """Nothing below."""

    def __getitem__(self, name):
        raise KeyError(name)


Box.children["letters"] = Letters


class Shelf:
    __name__ = ""
    __parent__ = None

    def __init__(self, request):
        self.number = request.matchdict["shelf"]

    def __getitem__(self, slot):
        if slot.isdigit():
            return Slot(slot, self)
        raise KeyError(slot)


class Slot(Node):
    pass
