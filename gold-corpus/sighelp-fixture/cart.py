class Cart:
    def __init__(self, price, name=''):
        self.price = price

    def add(self, item, count=1, *, gift=False):
        return self


def total(price, count):
    return price * count
