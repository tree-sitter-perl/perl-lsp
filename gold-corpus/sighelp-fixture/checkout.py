from cart import Cart, total

cart = Cart(1, 'tea')
cart.add('tea', 2)
cart.add('tea', gift=True)
Cart.add(cart, 'tea')
total(1, 2, 3)
total(4, 
