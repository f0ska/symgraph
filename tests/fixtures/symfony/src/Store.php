<?php

namespace Fixture;

final class Store
{
    public function create(): self
    {
        return new self();
    }

    public function save(): void {}
}
