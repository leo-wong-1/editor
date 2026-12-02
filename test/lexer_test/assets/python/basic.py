@app.route('/')
async def load(self, n: int = 3) -> str:
    return len(n) @ Shape.x # c