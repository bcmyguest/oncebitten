def total(prices):
    return sum(price.amount for price in prices)


def names(users):
    return [user.name for user in users]
