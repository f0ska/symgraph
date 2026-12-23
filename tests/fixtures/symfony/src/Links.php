<?php

namespace Fixture;

use Symfony\Bundle\FrameworkBundle\Controller\AbstractController;
use Symfony\Component\Routing\Generator\UrlGeneratorInterface;

final class Links extends AbstractController
{
    private const HOME = 'fixture.home';

    public function known(UrlGeneratorInterface $urls): void
    {
        $this->generateUrl(self::HOME);
        $this->redirectToRoute('fixture.old_home');
        $urls->generate(parameters: ['_locale' => 'fr'], name: 'fixture.article');
        $urls->generate('fixture.article.en');
        $urls->generate('fixture.post');
    }

    public function broken(UrlGeneratorInterface $urls, string $name): void
    {
        $this->redirectToRoute('fixture.missing');
        $urls->generate('fixture.plain');
        $urls->generate($name);
    }
}
